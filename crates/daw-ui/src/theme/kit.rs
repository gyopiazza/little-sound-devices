//! Gives the components of `gpui-kit` (buttons, menus, switches, selects, text fields) the look of
//! our [`Theme`](super::Theme).

use std::rc::Rc;

use gpui_kit::{
    App, SharedString,
    component::{Theme as KitTheme, ThemeMode},
    px, rgb,
};

use super::{Appearance, theme, tint};

/// Colours of the components of `gpui-kit`, by its names for them. What is not here keeps the
/// default of the kit, or is derived from these where the kit has none, so add what the app starts
/// to show. As `0xRRGGBB`, or `0xRRGGBBAA` where that is said.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KitColors {
    pub background: u32,
    pub foreground: u32,
    pub border: u32,
    pub input_border: u32,
    /// Around what has the keyboard focus.
    pub ring: u32,
    pub muted: u32,
    pub muted_text: u32,
    /// Behind the menu item under the pointer.
    pub highlight: u32,
    pub highlight_text: u32,
    /// Menus and tooltips.
    pub popover: u32,
    pub popover_text: u32,
    pub primary: u32,
    pub primary_hover: u32,
    pub primary_active: u32,
    pub primary_text: u32,
    pub secondary: u32,
    pub secondary_hover: u32,
    pub secondary_active: u32,
    pub secondary_text: u32,
    pub danger: u32,
    pub danger_text: u32,
    pub list: u32,
    /// Letters that match what is searched for.
    pub list_match: u32,
    pub switch_off: u32,
    /// `0xRRGGBBAA`.
    pub scroll_thumb: u32,
    pub scroll_thumb_hover: u32,
    pub radius: f32,
    pub radius_large: f32,
    /// Size of the text that has no size of its own. The kit also measures its controls in it: their
    /// heights, padding and text grow and shrink along with this.
    pub text: f32,
    pub shadow: bool,
}

/// Call once, after `gpui_kit::init`.
pub fn apply_theme(cx: &mut App) {
    let ours = theme();
    let kit = &ours.kit;
    let mode = match ours.appearance {
        Appearance::Dark => ThemeMode::Dark,
        Appearance::Light => ThemeMode::Light,
    };
    KitTheme::change(mode, None, cx);
    KitTheme::update(cx, |theme| {
        let registered = if mode.is_dark() { &theme.dark_theme } else { &theme.light_theme };
        let mut config = (**registered).clone();
        let hex = |color: u32| Some(SharedString::from(format!("#{color:06x}")));
        let hexa = |color: u32| Some(SharedString::from(format!("#{color:08x}")));
        let c = &mut config.colors;
        c.background = hex(kit.background);
        c.foreground = hex(kit.foreground);
        c.border = hex(kit.border);
        c.input = hex(kit.input_border);
        c.ring = hex(kit.ring);
        c.muted = hex(kit.muted);
        c.muted_foreground = hex(kit.muted_text);
        c.accent = hex(kit.highlight);
        c.accent_foreground = hex(kit.highlight_text);
        c.popover = hex(kit.popover);
        c.popover_foreground = hex(kit.popover_text);
        c.primary = hex(kit.primary);
        c.primary_hover = hex(kit.primary_hover);
        c.primary_active = hex(kit.primary_active);
        c.primary_foreground = hex(kit.primary_text);
        c.secondary = hex(kit.secondary);
        c.secondary_hover = hex(kit.secondary_hover);
        c.secondary_active = hex(kit.secondary_active);
        c.secondary_foreground = hex(kit.secondary_text);
        c.danger = hex(kit.danger);
        c.danger_foreground = hex(kit.danger_text);
        c.list = hex(kit.list);
        c.list_highlight_foreground = hex(kit.list_match);
        c.switch = hex(kit.switch_off);
        c.scrollbar_thumb = hexa(kit.scroll_thumb);
        c.scrollbar_thumb_hover = hexa(kit.scroll_thumb_hover);
        c.caret = hex(ours.colors.text_primary);
        theme.apply_config(&Rc::new(config));

        theme.colors.selection =
            tint(ours.colors.text_selection, ours.opacity.text_selection).into();
        theme.colors.caret = rgb(ours.colors.text_primary).into();
        theme.font_family = ours.font.into();
        theme.font_size = px(kit.text);
        theme.radius = px(kit.radius);
        theme.radius_lg = px(kit.radius_large);
        theme.shadow = kit.shadow;
    });
}
