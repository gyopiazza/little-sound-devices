//! Swappable studio color palette and audio formatting utilities.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use daw_core::TrackColor;
use gpui_kit::{
    App, Hsla, Pixels, Point, Rgba, ShapedLine, SharedString, TextAlign, TextRun, Window, px, rgb,
    rgba,
};

use crate::grid::GridLineKind;

const MAX_CACHED_TEXT_LINES: usize = 2048;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct TextCacheKey {
    text: SharedString,
    font_size_q: u32,
    color_hex: u32,
}

struct TextCacheEntry {
    line: Rc<ShapedLine>,
    last_used: u64,
}

struct TextCache {
    map: HashMap<TextCacheKey, TextCacheEntry>,
    clock: u64,
}

impl TextCache {
    fn new() -> Self {
        Self {
            // Start modest (~256 entries) rather than pre-allocating 2048 slots upfront.
            // Storing `Rc<ShapedLine>` avoids ~3 KB value copies on every cache hit.
            map: HashMap::with_capacity(256),
            clock: 0,
        }
    }

    fn get_or_shape(
        &mut self,
        window: &mut Window,
        text: &SharedString,
        font_size: f32,
        color_hex: u32,
        color: Hsla,
    ) -> Rc<ShapedLine> {
        let font_size_q = (font_size.max(4.0) * 100.0).round() as u32;
        let key = TextCacheKey {
            text: text.clone(),
            font_size_q,
            color_hex,
        };
        self.clock = self.clock.wrapping_add(1);
        let now = self.clock;
        if let Some(entry) = self.map.get_mut(&key) {
            entry.last_used = now;
            return Rc::clone(&entry.line);
        }
        if self.map.len() >= MAX_CACHED_TEXT_LINES {
            // True recency-based eviction: drop cold entries incrementally (64 at a time).
            let target_len = MAX_CACHED_TEXT_LINES - 64;
            let cutoff = now.saturating_sub(MAX_CACHED_TEXT_LINES as u64);
            self.map.retain(|_, e| e.last_used > cutoff);
            if self.map.len() > target_len {
                let mut stamps: Vec<u64> = self.map.values().map(|e| e.last_used).collect();
                let nth = self.map.len() - target_len;
                let (_, &mut thresh, _) = stamps.select_nth_unstable(nth);
                self.map.retain(|_, e| e.last_used > thresh);
            }
        }
        let line = Rc::new(window.text_system().shape_line(
            text.clone(),
            px(font_size),
            &[TextRun {
                len: text.len(),
                font: window.text_style().font(),
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            }],
            None,
        ));
        self.map.insert(
            key,
            TextCacheEntry {
                line: Rc::clone(&line),
                last_used: now,
            },
        );
        line
    }
}

thread_local! {
    static TEXT_LINE_CACHE: RefCell<TextCache> = RefCell::new(TextCache::new());
}

/// Shape (and LRU-cache) a single UI text line for canvas painting.
pub fn shape_line_cached(
    window: &mut Window,
    text: &SharedString,
    font_size: f32,
    color_hex: u32,
    color: Hsla,
) -> Rc<ShapedLine> {
    TEXT_LINE_CACHE.with(|c| {
        c.borrow_mut()
            .get_or_shape(window, text, font_size, color_hex, color)
    })
}

/// Paint a cached text line at `origin` with optional horizontal alignment width.
pub fn paint_text_cached(
    window: &mut Window,
    cx: &mut App,
    text: &SharedString,
    font_size: f32,
    color_hex: u32,
    color: Hsla,
    origin: Point<Pixels>,
    line_height: f32,
    align: TextAlign,
    align_width: Option<Pixels>,
) {
    if text.is_empty() {
        return;
    }
    let line = shape_line_cached(window, text, font_size, color_hex, color);
    let _ = line.paint(origin, px(line_height), align, align_width, window, cx);
}

/// Studio color tokens (Ableton Live–inspired dark defaults).
///
/// Pass a custom `StudioPalette` to any widget or use `StudioPalette::DARK`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StudioPalette {
    pub bg_dark: u32,
    pub bg_panel: u32,
    pub bg_surface: u32,
    pub bg_elevated: u32,
    pub bg_selected: u32,
    /// Base background of an unselected track's timeline lane.
    pub bg_lane: u32,
    /// Body of a selected mixer strip (subtler than `bg_selected`).
    pub bg_selected_soft: u32,
    /// Lane tint behind a selected track's timeline row.
    pub bg_selected_lane: u32,
    /// Name/header bar of a selected track (one step above `bg_selected`).
    pub bg_selected_strong: u32,
    /// Outline drawn around a selected mixer strip.
    pub selected_outline: u32,
    pub border: u32,
    pub border_strong: u32,
    pub accent: u32,
    pub accent_dim: u32,
    pub text_primary: u32,
    pub text_muted: u32,
    pub mute_active: u32,
    pub mute_off: u32,
    pub solo_active: u32,
    pub meter_green: u32,
    pub meter_amber: u32,
    pub meter_red: u32,
    /// Near-black gutter separating the main panels (doubles as the resize grab area).
    pub seam: u32,
    /// Resting color of the grip drawn in each panel resize gutter.
    pub seam_grip: u32,
    /// Timeline grid lines as translucent white (`0xRRGGBBAA`), so they keep
    /// the same relative contrast over any lane, selection, or editor background.
    pub grid_bar: u32,
    pub grid_beat: u32,
    pub grid_sub: u32,
    /// Translucent white lift laid over every other bar (zebra columns); a lift
    /// rather than a shade so it reads on near-black editor backgrounds too.
    pub bar_shade: u32,
    /// Scrollbars over content (`0xRRGGBBAA`).
    pub scroll_rail: u32,
    pub scroll_thumb: u32,

    /// Wells: the audio editor, note lanes, the master's lane and number fields.
    pub bg_inset: u32,
    /// Rulers and marker lanes along the timelines.
    pub bg_ruler: u32,
    pub bg_ruler_hover: u32,
    /// Where dragged files, plugins and clips can be dropped.
    pub bg_drop: u32,
    /// Lines inside an editor that separate less than `border` does.
    pub border_faint: u32,
    /// Hints that are read once.
    pub text_faint: u32,
    /// Behind selected text, seen at about half strength.
    pub text_selection: u32,
    pub warning: u32,
    /// Laid thinly over what a clip does not play.
    pub shade: u32,
    /// Behind dialogs (`0xRRGGBBAA`).
    pub backdrop: u32,

    /// The time selection, and rectangles drawn to select.
    pub selection: u32,
    pub selection_edge: u32,
    pub insert_marker: u32,
    /// Start and end of the loop, and of the region a clip plays.
    pub region_edge: u32,
    /// Outline of the clip under the pointer.
    pub hover_outline: u32,
    /// Note or marker under the pointer.
    pub hover: u32,
    /// Selected notes and markers, and the outline of selected clips.
    pub bright: u32,

    pub record: u32,
    pub record_dim: u32,
    pub record_edge: u32,
    /// Waveform and notes of the take being recorded.
    pub record_text: u32,
    pub automation: u32,
    pub warp: u32,
    pub probability: u32,
    pub send_fill: u32,
    /// Waveform outside the region a clip plays.
    pub wave_outside: u32,

    pub key_white: u32,
    pub key_black: u32,
    pub key_line: u32,
    /// Line under each C.
    pub key_octave: u32,

    pub format_vst3: u32,
    pub format_clap: u32,
    pub format_au: u32,
    pub format_native: u32,
}

impl StudioPalette {
    pub const DARK: Self = Self {
        bg_dark: 0x1A1C1F,
        bg_panel: 0x222428,
        bg_surface: 0x2B2E33,
        bg_elevated: 0x33373E,
        bg_selected: 0x454C59,
        bg_lane: 0x26292E,
        bg_selected_soft: 0x393E48,
        bg_selected_lane: 0x2F333C,
        bg_selected_strong: 0x4A5260,
        selected_outline: 0x6E7684,
        border: 0x3E424A,
        border_strong: 0x565C67,
        accent: 0xE8A85A,
        accent_dim: 0x6E512E,
        text_primary: 0xE2E5EA,
        text_muted: 0x8E95A0,
        mute_active: 0xE8A85A,
        mute_off: 0x454A52,
        solo_active: 0x4B9CD3,
        meter_green: 0x52B788,
        meter_amber: 0xE8A85A,
        meter_red: 0xE05A5A,
        seam: 0x121316,
        seam_grip: 0x50565F,
        grid_bar: 0xFFFFFF33,
        grid_beat: 0xFFFFFF1C,
        grid_sub: 0xFFFFFF10,
        bar_shade: 0xFFFFFF0F,
        scroll_rail: 0x0D0F12AA,
        scroll_thumb: 0x8B949E88,
        bg_inset: 0x141619,
        bg_ruler: 0x191C22,
        bg_ruler_hover: 0x232833,
        bg_drop: 0x2D333E,
        border_faint: 0x2A2E37,
        text_faint: 0x636B7A,
        text_selection: 0x2F92EE,
        warning: 0xE07A5F,
        shade: 0x000000,
        backdrop: 0x00000099,
        selection: 0x7CB8FF,
        selection_edge: 0xA8D4FF,
        insert_marker: 0x4DD6FF,
        region_edge: 0xE8ECF2,
        hover_outline: 0xB4C0D0,
        hover: 0xFFE082,
        bright: 0xFFFFFF,
        record: 0xE03E3E,
        record_dim: 0xB82828,
        record_edge: 0xFF5555,
        record_text: 0xFACDCD,
        automation: 0xFF5A5A,
        warp: 0xF2C94C,
        probability: 0x6BB5D8,
        send_fill: 0x3D6A8A,
        wave_outside: 0x7A8290,
        key_white: 0x2F333C,
        key_black: 0x181A1F,
        key_line: 0x22252C,
        key_octave: 0x4A505C,
        format_vst3: 0x6BB5D8,
        format_clap: 0x7CC576,
        format_au: 0xE8A85A,
        format_native: 0xA78BFA,
    };

    /// Grid line color for a bar, beat, or subdivision line.
    #[inline]
    pub fn grid_line(&self, kind: GridLineKind) -> Rgba {
        rgba(match kind {
            GridLineKind::Bar => self.grid_bar,
            GridLineKind::Beat => self.grid_beat,
            GridLineKind::Sub => self.grid_sub,
        })
    }
}

impl Default for StudioPalette {
    fn default() -> Self {
        Self::DARK
    }
}

/// `color` (`0xRRGGBB`) at `alpha`, for fills that let what is below show through.
#[inline]
pub fn tint(color: u32, alpha: f32) -> Rgba {
    Rgba { a: alpha, ..rgb(color) }
}

#[inline]
pub fn track_rgb(color: TrackColor) -> Rgba {
    rgb(color.0)
}

/// Format linear gain as decibels (`-inf`, `-6.0`, `+0.0`, `+3.5`).
pub fn format_db(gain: f32) -> String {
    if gain <= 0.0005 {
        "-inf".to_string()
    } else {
        let db = 20.0 * gain.log10();
        if db >= 0.0 {
            format!("+{db:.1}")
        } else {
            format!("{db:.1}")
        }
    }
}

/// Format stereo pan (`-1.0..=1.0`) as `50L`, `C`, `50R`.
pub fn format_pan(pan: f32) -> String {
    if pan.abs() < 0.02 {
        "C".to_string()
    } else if pan < 0.0 {
        format!("{}L", (-pan * 50.0).round() as i32)
    } else {
        format!("{}R", (pan * 50.0).round() as i32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_db_and_pan() {
        assert_eq!(format_db(0.0), "-inf");
        assert_eq!(format_db(1.0), "+0.0");
        assert_eq!(format_pan(0.0), "C");
        assert_eq!(format_pan(-1.0), "50L");
        assert_eq!(format_pan(0.5), "25R");
    }
}
