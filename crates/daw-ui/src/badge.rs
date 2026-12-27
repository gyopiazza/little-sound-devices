//! Reusable studio format badges and compact toggle pills.

use daw_core::PluginFormat;
use gpui_kit::{prelude::FluentBuilder as _, *};

use crate::theme::theme;

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// Compact pill badge displaying a plugin format (`VST3`, `CLAP`, `AU`, `NATIVE`).
#[derive(IntoElement)]
pub struct FormatBadge {
    format: PluginFormat,
}

impl FormatBadge {
    pub fn new(format: PluginFormat) -> Self {
        Self {
            format,
        }
    }
}

impl RenderOnce for FormatBadge {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let t = theme();
        let p = &t.colors;
        let color = match self.format {
            PluginFormat::Vst3 => p.format_vst3,
            PluginFormat::Clap => p.format_clap,
            PluginFormat::AudioUnit => p.format_au,
            PluginFormat::Native => p.format_native,
        };
        div()
            .h(px(t.control.small))
            .px(px(t.space.s4))
            .flex()
            .items_center()
            .rounded(px(t.radius.small))
            .bg(rgb(p.bg_dark))
            .border(px(t.stroke.thin))
            .border_color(rgb(color))
            .text_size(px(t.text.caption))
            .text_color(rgb(color))
            .child(self.format.badge())
    }
}

/// Quiet, single-coloured label for the kind of a track or plugin (`AUDIO`, `MIDI`, `VST3`).
#[derive(IntoElement)]
pub struct KindLabel(SharedString);

impl KindLabel {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self(label.into())
    }
}

impl RenderOnce for KindLabel {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let t = theme();
        let p = &t.colors;
        div()
            .flex_none()
            .px(px(t.space.s4))
            .rounded(px(t.radius.small))
            .bg(rgb(p.bg_dark))
            .text_size(px(t.text.caption))
            .text_color(rgb(p.text_muted))
            .child(self.0)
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
    radius: f32,
    join_right: bool,
    on_click: Option<ClickHandler>,
}

impl TogglePill {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, active: bool) -> Self {
        let t = theme();
        let p = &t.colors;
        Self {
            id: id.into(),
            label: label.into(),
            active,
            active_bg: p.accent,
            inactive_bg: p.mute_off,
            active_fg: p.bg_dark,
            inactive_fg: p.text_primary,
            width: None,
            height: t.control.small,
            radius: t.radius.medium,
            join_right: false,
            on_click: None,
        }
    }

    /// Blend in with a panel while off.
    pub fn quiet(self) -> Self {
        self.inactive_bg(theme().colors.bg_surface)
    }

    pub fn active_bg(mut self, hex: u32) -> Self {
        self.active_bg = hex;
        self
    }

    pub fn inactive_bg(mut self, hex: u32) -> Self {
        self.inactive_bg = hex;
        self
    }

    pub fn active_fg(mut self, hex: u32) -> Self {
        self.active_fg = hex;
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

    /// For a pill in the corner of something rounded: its [`nested_radius`](crate::nested_radius).
    pub fn radius(mut self, radius: f32) -> Self {
        self.radius = radius;
        self
    }

    /// Square off the right side, to continue into the button placed directly after it.
    pub fn join_right(mut self) -> Self {
        self.join_right = true;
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
        let t = theme();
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
            .when(self.width.is_none(), |el| el.px(px(t.space.s6)))
            .rounded(px(self.radius))
            .when(self.join_right, |el| el.rounded_r(px(0.0)))
            .bg(rgb(bg))
            .text_size(px(t.text.label))
            .text_color(rgb(fg))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .when_some(self.on_click, |el, handler| el.on_click(handler))
            .child(self.label)
            .test_support()
    }
}

/// Crisp vector wrench icon (for opening a Device's Plugin Editor) drawn via `PathBuilder`.
#[derive(IntoElement)]
pub struct WrenchIcon {
    size: f32,
    color: u32,
}

impl WrenchIcon {
    pub fn new(size: f32, color: u32) -> Self {
        Self { size, color }
    }
}

impl RenderOnce for WrenchIcon {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let color = rgb(self.color);
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _cx| {
                let x = f32::from(bounds.origin.x);
                let y = f32::from(bounds.origin.y);
                let w = f32::from(bounds.size.width);
                let h = f32::from(bounds.size.height);
                if w <= 0.0 || h <= 0.0 {
                    return;
                }
                let pt = |nx: f32, ny: f32| point(px(x + nx * w), px(y + ny * h));
                let mut pb = PathBuilder::fill();
                // Diagonal spanner silhouette symmetric across the bottom-left -> top-right axis.
                pb.move_to(pt(0.11, 0.89));
                pb.line_to(pt(0.09, 0.78));
                pb.line_to(pt(0.48, 0.39));
                pb.line_to(pt(0.44, 0.26));
                pb.line_to(pt(0.54, 0.11));
                pb.line_to(pt(0.71, 0.09));
                pb.line_to(pt(0.76, 0.14));
                pb.line_to(pt(0.64, 0.26));
                pb.line_to(pt(0.64, 0.36));
                pb.line_to(pt(0.74, 0.36));
                pb.line_to(pt(0.86, 0.24));
                pb.line_to(pt(0.91, 0.29));
                pb.line_to(pt(0.89, 0.46));
                pb.line_to(pt(0.74, 0.56));
                pb.line_to(pt(0.61, 0.52));
                pb.line_to(pt(0.22, 0.91));
                pb.close();
                if let Ok(path) = pb.build() {
                    window.paint_path(path, color);
                }
            },
        )
        .w(px(self.size))
        .h(px(self.size))
    }
}
