//! The arpeggiator editor screen, drawn with iced and the Verdigris UI kit.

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
use ui::core::perf::PerfCounters;
use ui::core::{keys as ui_keys, overlay, scene, shell};
use ui::kit;

use crate::editor::ArpEditor;
use crate::session::Shared;
use crate::ui::{
    Breadth, Button, ButtonContent, ButtonShape, ButtonSize, Color, Point, Rect, Sense, Surface,
};

mod icons;
mod knob;
mod marks;
mod motion;
mod plate;

use marks::{MarkPainter, marks_canvas};
use motion::{ArpOverlay, Live, NoteBadge};

const SKIN: kit::Skin = kit::skins::VERDIGRIS;

const COLUMN_GAP: f32 = 6.0;
const ROW_GAP: f32 = 8.0;
const HEADER_HEIGHT: f32 = 46.0;
const FOOTER_HEIGHT: f32 = 24.0;
const DECK_ROW_HEIGHT: f32 =
    kit::CAPTION_LINE * 2.0 + kit::CAPTION_GAP * 2.0 + SKIN.tokens.knob_small.diameter;
const DECK_ROW_GAP: f32 = 16.0;
const FADER_HEIGHT: f32 =
    DECK_ROW_HEIGHT * 2.0 + DECK_ROW_GAP - kit::CAPTION_LINE * 2.0 - kit::CAPTION_GAP * 2.0;
const LANE_TAG_WIDTH: f32 = 68.0;
const BADGE_WIDTH: f32 = 52.0;
const BADGE_HEIGHT: f32 = 20.0;
pub(super) const BADGE_TEXT: f32 = 11.0;
const VIRTUAL_WIDTH: f32 = 1000.0;
const CARD_TITLE: f32 = 11.5;
const CARD_META: f32 = 11.0;

pub(super) const DECK_TEXT: Color = Color::rgb(15, 26, 26);
pub(super) const DECK_MUTED: Color = Color::rgb(24, 52, 51);
pub(super) const DOCK_TEXT: Color = Color::rgb(218, 227, 229);
pub(super) const DOCK_MUTED_TEXT: Color = Color::rgb(154, 162, 165);

type El<'a> = Element<'a, Message, Theme, Renderer>;

static VIEWS: AtomicU64 = AtomicU64::new(0);
static PERF: PerfCounters = PerfCounters::new();

pub(super) struct Screen {
    editor: RefCell<PersistentState<ArpEditor>>,
    ctx: IcedNiceContext,
    repaint: PollSubNotifier,
    chrome: Chrome,
    space_key: Cell<usize>,
    wake_key: Cell<usize>,
}

struct Chrome {
    pressed: Cell<Option<u32>>,
    switch_val: Cell<Option<(u32, bool)>>,
    canvas: Cell<Option<(u32, f32, f32)>>,
    knob_drag: Cell<Option<knob::Drag>>,
    shift: Cell<bool>,
    wants_frame: Cell<bool>,
    pending_keys: Cell<bool>,
    pending_steps: Cell<Option<u16>>,
    ids: Cell<u32>,
    input_epoch: Cell<u64>,
    hover: Cell<Option<(u64, &'static str)>>,
}

#[derive(Clone, Debug)]
pub(super) enum Message {
    Press(u32),
    Switch(u32, bool),
    Poll,
    WindowAttached {
        space_key: usize,
        wake_key: usize,
    },
    Resized,
    Mods(iced::keyboard::Modifiers),
    WindowUnfocused,
    Space,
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

impl Screen {
    pub(super) fn boot(
        mut persistent: PersistentState<ArpEditor>,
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
            space_key: Cell::new(0),
            wake_key: Cell::new(0),
        };
        let shared = screen.editor.borrow().shared();
        overlay::prepare(
            Box::new(ArpOverlay::new(shared.clone())),
            screen.repaint.clone(),
            Some(note_overlay),
        );
        let space_enabled = shared.clone();
        let space_shared = shared;
        let space_repaint = screen.repaint.clone();
        let task = iced::window::run(iced::window::Id::unique(), move |window| {
            let wake_key = shell::attach_wake(window);
            overlay::attach(window);
            let space_key = ui_keys::attach_space(
                window,
                move || space_enabled.standalone.load(Ordering::Relaxed),
                move || space_shared.request_space_toggle(),
                space_repaint.clone(),
            );
            (space_key, wake_key)
        })
        .map(|(space_key, wake_key)| Message::WindowAttached {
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
                space_key,
                wake_key,
            } => {
                self.space_key.set(space_key);
                self.wake_key.set(wake_key);
            }
            Message::Resized => self.ctx.sync_window_size(),
            Message::Mods(mods) => {
                self.chrome.shift.set(mods.shift());
            }
            Message::WindowUnfocused => {
                self.chrome.shift.set(false);
                self.chrome.hover.set(None);
            }
            Message::Space => {
                if self.editor.borrow_mut().toggle_standalone_play() {
                    shell::request_repaint(&self.repaint);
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
        self.chrome.begin_frame();
        let key = {
            let mut editor = self.editor.borrow_mut();
            editor.prepare();
            let base = editor.chrome_key();
            drop(editor);
            let pending = self.chrome.pressed.get().is_some()
                || self.chrome.switch_val.get().is_some()
                || self.chrome.canvas.get().is_some();
            if pending {
                self.chrome.bump(base)
            } else {
                base
            }
        };

        let top = lazy(key, |_| self.rebuild_top());
        let controls = lazy(key, |_| self.rebuild_controls());
        let hover_key = self
            .chrome
            .hover
            .get()
            .map(|(tag, hint)| (tag, hint.as_ptr() as usize));
        let footer = lazy((key, hover_key), |_| self.rebuild_footer());
        let steps = self.with_editor(|editor, face| {
            editor.paint_step_dock(face);
        });

        let step_dock = container(column(steps).spacing(COLUMN_GAP).width(Length::Fill))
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
                step_dock.into(),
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
        VIEWS.fetch_add(1, Ordering::Relaxed);
        maybe_write_stats();
        scene::root(root.into(), Some(note_present))
    }

    fn rebuild_top(&self) -> El<'static> {
        let mut editor = self.editor.borrow_mut();
        let shared = editor.shared();
        let gui = editor.gui();
        let mut toolbar = Face::new(&self.chrome, shared.clone());
        let mut keys = Face::new(&self.chrome, shared);
        if let Some(gui) = gui {
            let setter = gui.param_setter();
            editor.paint_toolbar(&mut toolbar, &setter);
            editor.paint_keyboard_section(&mut keys);
        }
        drop(editor);
        column([
            container(toolbar.into_column())
                .width(Length::Fill)
                .height(Length::Fixed(HEADER_HEIGHT))
                .into(),
            container(keys.into_column())
                .width(Length::Fill)
                .height(Length::Shrink)
                .into(),
        ])
        .spacing(0.0)
        .width(Length::Fill)
        .into()
    }

    fn rebuild_controls(&self) -> El<'static> {
        let mut editor = self.editor.borrow_mut();
        let shared = editor.shared();
        let gui = editor.gui();
        let mut face = Face::new(&self.chrome, shared);
        if let Some(gui) = gui {
            let setter = gui.param_setter();
            editor.paint_controls(&mut face, &setter);
        }
        drop(editor);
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
        body: impl FnOnce(&mut ArpEditor, &mut Face<'_>),
    ) -> Vec<El<'static>> {
        let mut editor = self.editor.borrow_mut();
        let shared = editor.shared();
        let mut face = Face::new(&self.chrome, shared);
        body(&mut editor, &mut face);
        face.children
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
        overlay::shutdown();
        shell::shutdown_wake(self.wake_key.get());
        self.editor.borrow_mut().detach_gui();
        write_stats();
    }
}

pub(super) fn note_present() {
    PERF.record_present();
    maybe_write_stats();
}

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

fn write_stats() {
    let Some(path) = crate::profile::stats_path() else {
        return;
    };
    let views = VIEWS.load(Ordering::Relaxed);
    let perf = PERF.snapshot();
    let body = format!(
        "views {views}\npresents {}\npresent_hz {}\noverlay {}\noverlay_hz {}\n",
        perf.presents, perf.present_hz, perf.overlay, perf.overlay_hz,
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
            knob_drag: Cell::new(None),
            shift: Cell::new(false),
            wants_frame: Cell::new(false),
            pending_keys: Cell::new(false),
            pending_steps: Cell::new(None),
            ids: Cell::new(0),
            input_epoch: Cell::new(0),
            hover: Cell::new(None),
        }
    }

    fn begin_frame(&self) {
        self.ids.set(0);
        self.wants_frame.set(false);
        self.pending_keys.set(false);
        self.pending_steps.set(None);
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
        (base ^ epoch).wrapping_mul(0x100000001b3)
    }

    fn alloc(&self) -> u32 {
        let id = self.ids.get();
        self.ids.set(id.wrapping_add(1));
        id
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

    fn brand_right(&mut self) {
        self.push(plate::brand_right(DOCK_TEXT));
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
        .width(Length::FillPortion(68))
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
        .width(Length::FillPortion(32))
        .height(Length::Fill)
        .style(header_dark);

        self.push(
            row([left_band.into(), right_band.into()])
                .spacing(0.0)
                .width(Length::Fill)
                .height(Length::Fill),
        );
    }

    fn chord_title(&mut self, title: &str, subtitle: &str) {
        self.push(plate::chord_title(title, subtitle));
    }

    fn note_badge(&mut self) {
        self.push(
            iced::widget::canvas(NoteBadge {
                shared: self.shared.clone(),
            })
            .width(Length::Fixed(BADGE_WIDTH))
            .height(Length::Fixed(BADGE_HEIGHT)),
        );
    }

    fn lane_tag(&mut self, color: Color, name: &str, body: impl FnOnce(&mut Self)) {
        let mut nested = Face::new(self.chrome, self.shared.clone());
        nested.push(plate::lane_tag(
            color,
            name,
            LANE_TAG_WIDTH,
            crate::editor::STEP_LANE_HEIGHT,
            CARD_META,
        ));
        body(&mut nested);
        self.push(
            container(
                row(nested.children)
                    .spacing(2.0)
                    .width(Length::Shrink)
                    .height(Length::Fixed(crate::editor::STEP_LANE_HEIGHT))
                    .align_y(iced::alignment::Vertical::Center),
            )
            .padding(iced::Padding {
                top: 0.0,
                right: 4.0,
                bottom: 0.0,
                left: 0.0,
            })
            .height(Length::Fixed(crate::editor::STEP_LANE_HEIGHT))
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
                    container(
                        iced::widget::Space::new()
                            .width(Length::Fixed(1.0))
                            .height(Length::Fill),
                    )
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
        let mut nested = Face::new(self.chrome, self.shared.clone());
        body(&mut nested);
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
        let mut header_face = Face::new(self.chrome, self.shared.clone());
        header_right(&mut header_face);
        let mut nested = Face::new(self.chrome, self.shared.clone());
        body(&mut nested);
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
                .spacing(6.0)
                .width(Length::Fill)
                .align_y(iced::alignment::Vertical::Center),
        );
    }

    fn param_knob<P: Param>(&mut self, label: &str, param: &P, _setter: &ParamSetter<'_>) {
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

    fn param_fader<P: Param>(
        &mut self,
        label: &str,
        param: &P,
        bipolar: bool,
        _setter: &ParamSetter<'_>,
    ) {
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
            Length::Fixed(42.0),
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

    fn animate_keys(&mut self) {
        self.chrome.pending_keys.set(true);
    }

    fn animate_steps(&mut self, steps: u16) {
        self.chrome.pending_steps.set(Some(steps));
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
        let mut painter = MarkPainter::new();
        let result = draw(rect, &mut painter, click);

        let live = if self.chrome.pending_keys.take() {
            Some(Live::Keys {
                shared: self.shared.clone(),
            })
        } else if let Some(steps) = self.chrome.pending_steps.take() {
            Some(Live::Steps {
                shared: self.shared.clone(),
                steps,
            })
        } else {
            None
        };
        let hint = self.pending_hint.take();
        let hover_tag = match &live {
            Some(Live::Keys { .. }) => 0x2000,
            Some(Live::Steps { .. }) => 0x1000,
            None => hint.map_or(0, |h| h.as_ptr() as u64),
        };
        let mut widget = marks_canvas(painter.marks, virtual_w, id, live, hint, hover_tag);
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
    iced::Color::from_rgba8(color.r, color.g, color.b, color.a as f32 / 255.0)
}
