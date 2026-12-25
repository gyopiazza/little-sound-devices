//! Single lines of text for canvas painting, shaped once and kept while they are in use.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::{
    App, Hsla, Pixels, Point, ShapedLine, SharedString, TextAlign, TextRun, Window, px,
};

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
