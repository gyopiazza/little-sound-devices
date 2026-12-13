//! Reusable studio format badges and compact toggle pills.

use daw_core::PluginFormat;
use gpui_kit::{prelude::FluentBuilder as _, *};

use crate::theme::StudioPalette;

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// Compact pill badge displaying a plugin format (`VST3`, `CLAP`, `AU`, `NATIVE`).
#[derive(IntoElement)]
pub struct FormatBadge {
    format: PluginFormat,
    palette: StudioPalette,
}

impl FormatBadge {
    pub fn new(format: PluginFormat) -> Self {
        Self {
            format,
            palette: StudioPalette::DARK,
        }
    }

    pub fn palette(mut self, palette: StudioPalette) -> Self {
        self.palette = palette;
        self
    }
}

impl RenderOnce for FormatBadge {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let p = self.palette;
        let color = match self.format {
            PluginFormat::Vst3 => 0x6BB5D8,
            PluginFormat::Clap => 0x7CC576,
            PluginFormat::AudioUnit => 0xE8A85A,
            PluginFormat::Native => 0xA78BFA,
        };
        div()
            .px(px(4.0))
            .py(px(1.0))
            .rounded(px(2.0))
            .bg(rgb(p.bg_dark))
            .border_1()
            .border_color(rgb(color))
            .text_size(px(9.0))
            .text_color(rgb(color))
            .child(self.format.badge())
    }
}

/// Compact studio toggle button (Mute, Solo, Bypass, Play/Stop, etc.).
#[derive(IntoElement)]
pub struct TogglePill {
    id: ElementId,
    label: SharedString,
    active: bool,
    active_bg: u32,
    inactive_bg: u32,
    active_fg: u32,
    inactive_fg: u32,
    width: Option<f32>,
    height: f32,
    on_click: Option<ClickHandler>,
}

impl TogglePill {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, active: bool) -> Self {
        let p = StudioPalette::DARK;
        Self {
            id: id.into(),
            label: label.into(),
            active,
            active_bg: p.accent,
            inactive_bg: p.mute_off,
            active_fg: p.bg_dark,
            inactive_fg: p.text_primary,
            width: None,
            height: 18.0,
            on_click: None,
        }
    }

    pub fn active_bg(mut self, hex: u32) -> Self {
        self.active_bg = hex;
        self
    }

    pub fn inactive_bg(mut self, hex: u32) -> Self {
        self.inactive_bg = hex;
        self
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    pub fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for TogglePill {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let bg = if self.active {
            self.active_bg
        } else {
            self.inactive_bg
        };
        let fg = if self.active {
            self.active_fg
        } else {
            self.inactive_fg
        };

        div()
            .id(self.id)
            .flex_none()
            .h(px(self.height))
            .when_some(self.width, |el, w| el.w(px(w)))
            .when(self.width.is_none(), |el| el.px(px(6.0)))
            .rounded(px(2.0))
            .bg(rgb(bg))
            .text_size(px(10.0))
            .text_color(rgb(fg))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .when_some(self.on_click, |el, handler| el.on_click(handler))
            .child(self.label)
    }
}
