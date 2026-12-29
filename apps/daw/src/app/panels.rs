//! Cached views of the panels, so that a change in one does not redraw the others.

use std::cell::RefCell;
use std::rc::Rc;

use daw_core::DawHost;
use daw_ui::WaveformTiles;
use gpui_kit::{component::menu::PopupMenu, *};

use super::{ActivePanel, DawApp, DragState, TrackPanel};
use crate::ui::arrangement::render_arrangement_panel;
use crate::ui::browser::render_browser_panel;
use crate::ui::clip_detail::render_clip_detail_panel;
use crate::ui::devices::render_devices_panel;
use crate::ui::mixer::render_mixer_panel;
use crate::ui::transport::render_transport_bar;

type RenderPanel<H> = fn(&mut DawApp<H>, &mut Window, &mut Context<DawApp<H>>) -> AnyElement;

/// A part of the window that draws [`DawApp`] and is redrawn on its own.
pub struct PanelView<H: DawHost> {
    daw: WeakEntity<DawApp<H>>,
    content: RenderPanel<H>,
}

impl<H: DawHost> Render for PanelView<H> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = div().size_full();
        let Some(app) = self.daw.upgrade() else {
            return panel;
        };
        let content = self.content;
        app.update(cx, |app, cx| {
            app.profile_begin_render(false, window, cx);
            app.update_overlay_layout_state();
            panel
                .relative()
                .child(content(app, window, cx))
                .child(DawApp::panel_sync_canvas(app, false, cx))
        })
    }
}

pub(super) struct Panels<H: DawHost> {
    pub transport: Entity<PanelView<H>>,
    pub arrangement: Entity<PanelView<H>>,
    pub clip_detail: Entity<PanelView<H>>,
    pub mixer: Entity<PanelView<H>>,
    pub devices: Entity<PanelView<H>>,
    pub browser: Entity<PanelView<H>>,
}

impl<H: DawHost> Panels<H> {
    pub fn new(cx: &mut Context<DawApp<H>>) -> Self {
        let daw = cx.entity().downgrade();
        let mut panel = |content: RenderPanel<H>| {
            let daw = daw.clone();
            cx.new(|_| PanelView { daw, content })
        };
        Self {
            transport: panel(|app, _, cx| render_transport_bar(app, cx).into_any_element()),
            arrangement: panel(arrangement),
            clip_detail: panel(clip_detail),
            mixer: panel(|app, window, cx| {
                app.schedule_drag_autoscroll(window, cx);
                render_mixer_panel(app, cx).into_any_element()
            }),
            devices: panel(|app, _, cx| {
                app.watch_shown_devices();
                app.read_control_values();
                render_devices_panel(app, cx).into_any_element()
            }),
            browser: panel(browser),
        }
    }

    fn all(&self) -> [&Entity<PanelView<H>>; 6] {
        [
            &self.transport,
            &self.arrangement,
            &self.clip_detail,
            &self.mixer,
            &self.devices,
            &self.browser,
        ]
    }
}

/// `panel` as large as the space it is put in.
pub(super) fn filling<H: DawHost>(panel: &Entity<PanelView<H>>) -> impl IntoElement + use<H> {
    panel.clone().cached(StyleRefinement::default().size_full())
}

fn arrangement<H: DawHost>(
    app: &mut DawApp<H>,
    window: &mut Window,
    cx: &mut Context<DawApp<H>>,
) -> AnyElement {
    app.scroll_while_scrubbing(ActivePanel::Arrangement, window, cx);
    // The browser lists what the clips use.
    if app.settings.browser.visible && app.is_project_audio_outdated() {
        cx.on_next_frame(window, |app, _, cx| app.notify_browser(cx));
    }
    app.schedule_drag_autoscroll(window, cx);
    div()
        .size_full()
        .child(render_arrangement_panel(app, cx))
        .child(app.waveforms.arrangement.sweeper())
        .into_any_element()
}

fn clip_detail<H: DawHost>(
    app: &mut DawApp<H>,
    window: &mut Window,
    cx: &mut Context<DawApp<H>>,
) -> AnyElement {
    app.settle_detail_view();
    app.scroll_while_scrubbing(ActivePanel::ClipDetail, window, cx);
    div()
        .size_full()
        .child(render_clip_detail_panel(app, cx))
        .child(app.waveforms.clip_detail.sweeper())
        .into_any_element()
}

fn browser<H: DawHost>(
    app: &mut DawApp<H>,
    window: &mut Window,
    cx: &mut Context<DawApp<H>>,
) -> AnyElement {
    app.schedule_preview_frame(window, cx);
    app.sync_project_audio();
    div()
        .size_full()
        .child(render_browser_panel(app, cx))
        .child(app.waveforms.browser.sweeper())
        .into_any_element()
}

/// The menus of a [`value_menu`](crate::ui::widgets::value_menu) that are open. The one that was
/// opened last is often still there when the next one opens.
#[derive(Clone, Default)]
pub struct OpenMenus(Rc<RefCell<Vec<WeakEntity<PopupMenu>>>>);

impl OpenMenus {
    pub fn opened(&self, menu: WeakEntity<PopupMenu>) {
        self.0.borrow_mut().push(menu);
    }

    pub fn any(&self) -> bool {
        self.0.borrow().iter().any(|menu| menu.upgrade().is_some())
    }

    pub fn forget_closed(&self) {
        self.0.borrow_mut().retain(|menu| menu.upgrade().is_some());
    }

    pub fn close(&self, cx: &mut App) {
        let menus = std::mem::take(&mut *self.0.borrow_mut());
        // Later, because this may be called by an item of the menu.
        cx.defer(move |cx| {
            for menu in menus {
                let _ = menu.update(cx, |_, cx| cx.emit(DismissEvent));
            }
        });
    }
}

/// Waveform tiles on screen, per panel that paints waveforms.
#[derive(Default)]
pub struct PanelWaveforms {
    pub arrangement: WaveformTiles,
    pub clip_detail: WaveformTiles,
    pub browser: WaveformTiles,
}

impl<H: DawHost> DawApp<H> {
    fn scroll_while_scrubbing(
        &mut self,
        in_panel: ActivePanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(DragState::ScrubPlayhead { panel, .. }) = self.drag.state
            && panel == in_panel
        {
            self.schedule_scrub_autoscroll(window, cx);
        }
    }

    fn redraw(&self, panel: &Entity<PanelView<H>>, cx: &mut Context<Self>) {
        self.profile_mark_frame_demand();
        panel.update(cx, |_, cx| cx.notify());
    }

    pub fn notify_transport(&self, cx: &mut Context<Self>) {
        self.redraw(&self.panels.transport, cx);
    }

    pub fn notify_arrangement(&self, cx: &mut Context<Self>) {
        self.redraw(&self.panels.arrangement, cx);
    }

    pub fn notify_clip_detail(&self, cx: &mut Context<Self>) {
        self.redraw(&self.panels.clip_detail, cx);
    }

    pub fn notify_mixer(&self, cx: &mut Context<Self>) {
        self.redraw(&self.panels.mixer, cx);
    }

    pub fn notify_devices(&self, cx: &mut Context<Self>) {
        self.redraw(&self.panels.devices, cx);
    }

    pub fn notify_browser(&self, cx: &mut Context<Self>) {
        self.redraw(&self.panels.browser, cx);
    }

    pub(super) fn notify_track_panel(&self, panel: TrackPanel, cx: &mut Context<Self>) {
        match panel {
            TrackPanel::Arrangement => self.notify_arrangement(cx),
            TrackPanel::Mixer => self.notify_mixer(cx),
        }
    }

    /// What commands are about.
    pub fn active_panel(&self) -> ActivePanel {
        self.active_panel
    }

    /// Make commands about `panel`. What only the Clip Detail shows as selected does not stay so
    /// without it, as commands would be about something else.
    pub fn activate_panel(&mut self, panel: ActivePanel, cx: &mut Context<Self>) {
        self.leave_devices(cx);
        let previous = std::mem::replace(&mut self.active_panel, panel);
        if previous != ActivePanel::ClipDetail || panel == previous {
            return;
        }
        let selection = &mut self.selection;
        let has_marker = selection.warp_marker.take().is_some();
        if has_marker || !selection.notes.is_empty() || !selection.clip_bars.is_empty() {
            selection.notes.clear();
            selection.clip_bars.clear();
            self.notify_clip_detail(cx);
        }
    }

    pub fn notify_active_panel(&self, cx: &mut Context<Self>) {
        self.notify_panel(self.active_panel, cx);
    }

    pub(super) fn notify_panel(&self, panel: ActivePanel, cx: &mut Context<Self>) {
        match panel {
            ActivePanel::Arrangement => self.notify_arrangement(cx),
            ActivePanel::ClipDetail => self.notify_clip_detail(cx),
        }
    }

    pub fn notify_all(&self, cx: &mut Context<Self>) {
        for panel in self.panels.all() {
            self.redraw(panel, cx);
        }
        cx.notify();
    }
}
