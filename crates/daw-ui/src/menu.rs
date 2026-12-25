//! Helpers for the menus of `gpui-kit`, the only ones there are.

use daw_core::{PluginDescriptor, PluginFormat};
use gpui_kit::{
    component::menu::{PopupMenu, PopupMenuItem},
    *,
};

use crate::theme::theme;

/// Items of a menu that belong together.
pub trait MenuGroup {
    /// Add `items`, with a line between them and the items before. Nothing happens if there are
    /// none.
    fn group(self, items: impl IntoIterator<Item = PopupMenuItem>) -> Self;
}

impl MenuGroup for PopupMenu {
    fn group(self, items: impl IntoIterator<Item = PopupMenuItem>) -> Self {
        let mut items = items.into_iter().peekable();
        if items.peek().is_none() {
            return self;
        }
        let menu = if self.is_empty() { self } else { self.separator() };
        items.fold(menu, PopupMenu::item)
    }
}

/// Append `"Add Plugin"` submenus grouped by format (`VST3`, `CLAP`, `AU`, `NATIVE`)
/// to any `gpui-kit` `PopupMenu`, invoking `on_select` with the chosen descriptor.
pub fn append_plugin_submenus<F>(
    menu: PopupMenu,
    plugins: &[PluginDescriptor],
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
    on_select: F,
) -> PopupMenu
where
    F: Fn(PluginDescriptor, &mut Window, &mut App) + Clone + 'static,
{
    let formats = [
        (PluginFormat::AudioUnit, "AudioUnit (AU)"),
        (PluginFormat::Vst3, "VST3 Plugins"),
        (PluginFormat::Clap, "CLAP Plugins"),
        (PluginFormat::Native, "Native Devices"),
    ];

    let mut out = menu;
    let mut any_added = false;
    for (fmt, label) in formats {
        let matching: Vec<PluginDescriptor> = plugins
            .iter()
            .filter(|p| p.format == fmt)
            .cloned()
            .collect();
        if matching.is_empty() {
            continue;
        }
        any_added = true;
        let on_select = on_select.clone();
        out = out.submenu(label, window, cx, move |mut sub, _w, _cx| {
            sub = sub.max_h(px(theme().menu.max_h)).scrollable(true);
            for desc in matching.iter().take(120) {
                let desc_clone = desc.clone();
                let on_select = on_select.clone();
                let item_label = if desc.vendor.is_empty() {
                    desc.name.clone()
                } else {
                    format!("{} — {}", desc.name, desc.vendor)
                };
                sub = sub.item(
                    PopupMenuItem::new(item_label).on_click(move |_ev, window, cx| {
                        on_select(desc_clone.clone(), window, cx);
                    }),
                );
            }
            sub
        });
    }

    if !any_added {
        out = out.item(PopupMenuItem::new("No plugins found (scanning...)").disabled(true));
    }
    out
}
