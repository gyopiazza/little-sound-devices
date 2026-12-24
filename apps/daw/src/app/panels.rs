//! Cached views of the panels, so that a change in one does not redraw the others.

use daw_core::DawHost;
use daw_ui::WaveformTiles;
use gpui_kit::*;

use crate::ui::transport::render_transport_bar;
use crate::ui::devices::render_devices_panel;
use crate::ui::browser::render_browser_panel;
use crate::ui::arrangement::render_arrangement_panel;
use crate::ui::clip_detail::render_clip_detail_panel;
use crate::ui::mixer::render_mixer_panel;
use super::{ActivePanel, DawApp, DragState};

/// Cached sub-view wrapper for the top Transport bar so spliced updates skip sibling panels.
pub struct TransportPanelView<H: DawHost> {
    pub(super) daw: WeakEntity<DawApp<H>>,
}

impl<H: DawHost> Render for TransportPanelView<H> {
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
pub struct ArrangementPanelView<H: DawHost> {
    pub(super) daw: WeakEntity<DawApp<H>>,
}

impl<H: DawHost> Render for ArrangementPanelView<H> {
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
                .child(this.waveforms.arrangement.sweeper())
                .child(DawApp::panel_sync_canvas(this, false, daw_cx))
                .into_any_element()
        })
    }
}

/// Cached sub-view wrapper for the Clip Detail / Piano Roll panel.
pub struct ClipDetailPanelView<H: DawHost> {
    pub(super) daw: WeakEntity<DawApp<H>>,
}

impl<H: DawHost> Render for ClipDetailPanelView<H> {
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
                .child(this.waveforms.clip_detail.sweeper())
                .child(DawApp::panel_sync_canvas(this, false, daw_cx))
                .into_any_element()
        })
    }
}

/// Cached sub-view wrapper for the Mixer panel.
pub struct MixerPanelView<H: DawHost> {
    pub(super) daw: WeakEntity<DawApp<H>>,
}

impl<H: DawHost> Render for MixerPanelView<H> {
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
pub struct DevicesPanelView<H: DawHost> {
    pub(super) daw: WeakEntity<DawApp<H>>,
}

impl<H: DawHost> Render for DevicesPanelView<H> {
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

/// Cached sub-view wrapper for the Browser panel.
pub struct BrowserPanelView<H: DawHost> {
    pub(super) daw: WeakEntity<DawApp<H>>,
}

impl<H: DawHost> Render for BrowserPanelView<H> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(app) = self.daw.upgrade() else {
            return div().size_full().into_any_element();
        };
        app.update(cx, |this, daw_cx| {
            this.profile_begin_render(false, window, daw_cx);
            this.update_overlay_layout_state();
            this.schedule_preview_frame(window, daw_cx);
            div()
                .size_full()
                .relative()
                .child(render_browser_panel(this, daw_cx))
                .child(this.waveforms.browser.sweeper())
                .child(DawApp::panel_sync_canvas(this, false, daw_cx))
                .into_any_element()
        })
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

    #[inline]
    pub fn notify_browser(&self, cx: &mut Context<Self>) {
        self.profile_mark_frame_demand();
        self.panel_browser.update(cx, |_, c| c.notify());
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
        self.panel_browser.update(cx, |_, c| c.notify());
        cx.notify();
    }
}
