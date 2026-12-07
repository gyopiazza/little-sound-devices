//! Single instanced quad batch with hash-cached static text, live text, and
//! vector icon layers.
//!
//! Chrome, waveforms, pattern lanes, and meters share one instanced quad draw.
//! Labels and icons share hash-cached `canvas::Cache` layers so unchanged text
//! or icons are never re-shaped or re-tessellated on unrelated repaints.
//!
//! Do not replace the quad batch with cached meshes or retained textures: both
//! split render passes or cost more CPU than uploading this quad batch.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU64, Ordering};

use nice_plug_iced::iced::advanced::graphics::geometry::Renderer as _;
use nice_plug_iced::iced::advanced::layout::{self, Layout};
use nice_plug_iced::iced::advanced::mouse;
use nice_plug_iced::iced::advanced::renderer::{self, Renderer as _};
use nice_plug_iced::iced::advanced::widget::{self, Tree, Widget};
use nice_plug_iced::iced::advanced::{Clipboard, Shell, overlay};
use nice_plug_iced::iced::widget::canvas::{self, Cache};
use nice_plug_iced::iced::{
    self, Background, Border, Element, Event, Pixels, Point, Rectangle, Renderer, Shadow, Size,
    Theme, Vector,
};

use super::color::Color;
use super::icon::SvgIcon;

const HASH_BASIS: u64 = 0xcbf29ce484222325;
const HASH_PRIME: u64 = 0x100000001b3;

#[inline(always)]
fn hash_mix(hash: u64, value: u64) -> u64 {
    (hash ^ value).wrapping_mul(HASH_PRIME)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VAlign {
    Top,
    Middle,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextWeight {
    #[default]
    Regular,
    Medium,
    Semibold,
    Bold,
}

impl TextWeight {
    fn into_iced(self) -> iced::font::Weight {
        match self {
            Self::Regular => iced::font::Weight::Normal,
            Self::Medium => iced::font::Weight::Medium,
            Self::Semibold => iced::font::Weight::Semibold,
            Self::Bold => iced::font::Weight::Bold,
        }
    }

    fn tag(self) -> u64 {
        match self {
            Self::Regular => 1,
            Self::Medium => 2,
            Self::Semibold => 3,
            Self::Bold => 4,
        }
    }
}

/// Resolve the scene UI font for `weight`.
///
/// On macOS, `Helvetica Neue` provides distinct static faces (`Regular`,
/// `Medium`, `Bold`), whereas `Family::SansSerif` falls back to `.SF NS`
/// (a variable font whose non-default weights collapse to Regular in `fontdb`).
pub fn font(weight: TextWeight) -> iced::Font {
    #[cfg(target_os = "macos")]
    let base = iced::Font::with_name("Helvetica Neue");
    #[cfg(not(target_os = "macos"))]
    let base = iced::Font::default();
    iced::Font {
        weight: weight.into_iced(),
        ..base
    }
}

struct QuadStamp {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    color: Color,
}

struct TextStamp {
    x: f32,
    y: f32,
    max_width: f32,
    size: f32,
    color: Color,
    align_x: HAlign,
    align_y: VAlign,
    line_height: f32,
    weight: TextWeight,
    text: String,
}

struct IconStamp {
    cx: f32,
    cy: f32,
    size: f32,
    icon: SvgIcon,
    color: Color,
}

struct Buffer {
    quads: Vec<QuadStamp>,
    /// Live overlay fallback marks painted in a later layer above the batch.
    live_quads: Vec<QuadStamp>,
    /// Vector icon glyphs painted above the quad batch.
    icons: Vec<IconStamp>,
    texts: Vec<TextStamp>,
    /// Live text (e.g. meter readout) kept out of `texts` so a moving value
    /// does not re-prepare every other label.
    live_text: Vec<TextStamp>,
}

struct CachedLayers {
    cache: Cache,
    hash: Cell<u64>,
    live_cache: Cache,
    live_hash: Cell<u64>,
    icon_cache: Cache,
    icon_hash: Cell<u64>,
}

static CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static CACHE_MISSES: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static SCENE: RefCell<Buffer> = RefCell::new(Buffer {
        quads: Vec::with_capacity(128),
        live_quads: Vec::with_capacity(16),
        icons: Vec::with_capacity(8),
        texts: Vec::with_capacity(64),
        live_text: Vec::with_capacity(2),
    });
    static LAYERS: RefCell<CachedLayers> = RefCell::new(CachedLayers {
        cache: Cache::new(),
        hash: Cell::new(0),
        live_cache: Cache::new(),
        live_hash: Cell::new(0),
        icon_cache: Cache::new(),
        icon_hash: Cell::new(0),
    });
}

/// Clear all per-frame scene buffers before widgets draw.
pub fn begin_frame() {
    SCENE.with(|scene| {
        let mut scene = scene.borrow_mut();
        scene.quads.clear();
        scene.live_quads.clear();
        scene.icons.clear();
        scene.texts.clear();
        scene.live_text.clear();
    });
}

/// Record a quad into the main single-batch layer.
pub fn quad(x: f32, y: f32, w: f32, h: f32, radius: f32, color: Color) {
    push_quad(QuadSlot::Chrome, x, y, w, h, radius, color);
}

/// Record a quad painted in a later layer above the main quad batch.
pub fn live_quad(x: f32, y: f32, w: f32, h: f32, radius: f32, color: Color) {
    push_quad(QuadSlot::Live, x, y, w, h, radius, color);
}

/// Record one vector icon glyph painted above the quad batch.
pub fn icon(cx: f32, cy: f32, size: f32, icon: SvgIcon, color: Color) {
    SCENE.with(|scene| {
        scene.borrow_mut().icons.push(IconStamp {
            cx,
            cy,
            size,
            icon,
            color,
        });
    });
}

enum QuadSlot {
    Chrome,
    Live,
}

fn push_quad(slot: QuadSlot, x: f32, y: f32, w: f32, h: f32, radius: f32, color: Color) {
    if w < 0.5 || h < 0.5 {
        return;
    }
    let radius = radius.min(w * 0.5).min(h * 0.5);
    SCENE.with(|scene| {
        let mut scene = scene.borrow_mut();
        let list = match slot {
            QuadSlot::Chrome => &mut scene.quads,
            QuadSlot::Live => &mut scene.live_quads,
        };
        list.push(QuadStamp {
            x,
            y,
            w,
            h,
            radius,
            color,
        });
    });
}

/// Record a static text label into the hash-cached text layer.
#[allow(clippy::too_many_arguments)]
pub fn text(
    x: f32,
    y: f32,
    max_width: f32,
    size: f32,
    color: Color,
    align_x: HAlign,
    align_y: VAlign,
    line_height: f32,
    text: &str,
) {
    text_weighted(
        x,
        y,
        max_width,
        size,
        color,
        align_x,
        align_y,
        line_height,
        TextWeight::Regular,
        text,
    );
}

/// Record a static text label with an explicit font weight into the hash-cached text layer.
#[allow(clippy::too_many_arguments)]
pub fn text_weighted(
    x: f32,
    y: f32,
    max_width: f32,
    size: f32,
    color: Color,
    align_x: HAlign,
    align_y: VAlign,
    line_height: f32,
    weight: TextWeight,
    text: &str,
) {
    push_text(
        TextSlot::Stable,
        x,
        y,
        max_width,
        size,
        color,
        align_x,
        align_y,
        line_height,
        weight,
        text,
    );
}

/// Record a frequently changing text label into the separate live-text cache.
#[allow(clippy::too_many_arguments)]
pub fn live_text(
    x: f32,
    y: f32,
    max_width: f32,
    size: f32,
    color: Color,
    align_x: HAlign,
    align_y: VAlign,
    line_height: f32,
    text: &str,
) {
    push_text(
        TextSlot::Live,
        x,
        y,
        max_width,
        size,
        color,
        align_x,
        align_y,
        line_height,
        TextWeight::Bold,
        text,
    );
}

enum TextSlot {
    Stable,
    Live,
}

#[allow(clippy::too_many_arguments)]
fn push_text(
    slot: TextSlot,
    x: f32,
    y: f32,
    max_width: f32,
    size: f32,
    color: Color,
    align_x: HAlign,
    align_y: VAlign,
    line_height: f32,
    weight: TextWeight,
    text: &str,
) {
    if text.is_empty() || max_width < 1.0 {
        return;
    }
    SCENE.with(|scene| {
        let mut scene = scene.borrow_mut();
        let list = match slot {
            TextSlot::Stable => &mut scene.texts,
            TextSlot::Live => &mut scene.live_text,
        };
        list.push(TextStamp {
            x,
            y,
            max_width,
            size,
            color,
            align_x,
            align_y,
            line_height,
            weight,
            text: text.to_owned(),
        });
    });
}

/// Cumulative `(hits, misses)` for the hash-cached text layers.
pub fn cache_stats() -> (u64, u64) {
    (
        CACHE_HITS.load(Ordering::Relaxed),
        CACHE_MISSES.load(Ordering::Relaxed),
    )
}

fn hash_texts(texts: &[TextStamp]) -> u64 {
    let mut hash = HASH_BASIS;
    for stamp in texts {
        hash = hash_mix(hash, stamp.x.to_bits() as u64);
        hash = hash_mix(hash, stamp.y.to_bits() as u64);
        hash = hash_mix(hash, stamp.max_width.to_bits() as u64);
        hash = hash_mix(hash, stamp.size.to_bits() as u64);
        hash = hash_mix(hash, stamp.line_height.to_bits() as u64);
        hash = hash_mix(
            hash,
            u32::from_le_bytes([stamp.color.r, stamp.color.g, stamp.color.b, stamp.color.a]) as u64,
        );
        hash = hash_mix(
            hash,
            match stamp.align_x {
                HAlign::Left => 1,
                HAlign::Center => 2,
                HAlign::Right => 3,
            },
        );
        hash = hash_mix(
            hash,
            match stamp.align_y {
                VAlign::Top => 1,
                VAlign::Middle => 2,
            },
        );
        hash = hash_mix(hash, stamp.weight.tag());
        for byte in stamp.text.bytes() {
            hash = hash_mix(hash, byte as u64);
        }
    }
    hash
}

fn emit(renderer: &mut Renderer, stamp: &QuadStamp, origin_x: f32, origin_y: f32) {
    renderer.fill_quad(
        iced::core::renderer::Quad {
            bounds: Rectangle {
                x: stamp.x - origin_x,
                y: stamp.y - origin_y,
                width: stamp.w,
                height: stamp.h,
            },
            border: Border {
                color: iced::Color::TRANSPARENT,
                width: 0.0,
                radius: stamp.radius.into(),
            },
            shadow: Shadow::default(),
            snap: true,
        },
        Background::Color(stamp.color.into_iced()),
    );
}

fn paint_text(frame: &mut canvas::Frame, origin_x: f32, origin_y: f32, stamp: &TextStamp) {
    let (align_x, align_y) = match (stamp.align_x, stamp.align_y) {
        (HAlign::Left, VAlign::Top) => (
            iced::widget::text::Alignment::Left,
            iced::alignment::Vertical::Top,
        ),
        (HAlign::Left, VAlign::Middle) => (
            iced::widget::text::Alignment::Left,
            iced::alignment::Vertical::Center,
        ),
        (HAlign::Center, VAlign::Top) => (
            iced::widget::text::Alignment::Center,
            iced::alignment::Vertical::Top,
        ),
        (HAlign::Center, VAlign::Middle) => (
            iced::widget::text::Alignment::Center,
            iced::alignment::Vertical::Center,
        ),
        (HAlign::Right, VAlign::Top) => (
            iced::widget::text::Alignment::Right,
            iced::alignment::Vertical::Top,
        ),
        (HAlign::Right, VAlign::Middle) => (
            iced::widget::text::Alignment::Right,
            iced::alignment::Vertical::Center,
        ),
    };
    frame.fill_text(canvas::Text {
        content: stamp.text.clone(),
        position: Point::new(stamp.x - origin_x, stamp.y - origin_y),
        max_width: stamp.max_width,
        color: stamp.color.into_iced(),
        size: Pixels(stamp.size),
        line_height: iced::widget::text::LineHeight::Relative(stamp.line_height),
        font: font(stamp.weight),
        align_x,
        align_y,
        shaping: iced::widget::text::Shaping::Basic,
    });
}

fn flush(renderer: &mut Renderer, bounds: Rectangle) {
    let origin_x = bounds.x;
    let origin_y = bounds.y;
    renderer.with_translation(Vector::new(origin_x, origin_y), |renderer| {
        SCENE.with(|scene| {
            let scene = scene.borrow();
            for stamp in &scene.quads {
                emit(renderer, stamp, origin_x, origin_y);
            }
        });
        paint_labels(renderer, bounds, origin_x, origin_y);
        paint_icons(renderer, bounds, origin_x, origin_y);
    });
    let has_live = SCENE.with(|scene| !scene.borrow().live_quads.is_empty());
    if has_live {
        renderer.with_layer(bounds, |renderer| {
            renderer.with_translation(Vector::new(origin_x, origin_y), |renderer| {
                SCENE.with(|scene| {
                    let scene = scene.borrow();
                    for stamp in &scene.live_quads {
                        emit(renderer, stamp, origin_x, origin_y);
                    }
                });
            });
        });
    }
}

fn paint_labels(renderer: &mut Renderer, bounds: Rectangle, origin_x: f32, origin_y: f32) {
    let size = Size::new(bounds.width.max(1.0), bounds.height.max(1.0));
    let stable_hash = SCENE.with(|scene| hash_texts(&scene.borrow().texts));
    let live_hash = SCENE.with(|scene| hash_texts(&scene.borrow().live_text));
    let (stable, live) = LAYERS.with(|layer| {
        let layer = layer.borrow();
        note_text(&layer.hash, stable_hash, &layer.cache);
        note_text(&layer.live_hash, live_hash, &layer.live_cache);
        let stable = layer.cache.draw(renderer, size, |frame| {
            SCENE.with(|scene| {
                let scene = scene.borrow();
                for stamp in &scene.texts {
                    paint_text(frame, origin_x, origin_y, stamp);
                }
            });
        });
        let live = layer.live_cache.draw(renderer, size, |frame| {
            SCENE.with(|scene| {
                let scene = scene.borrow();
                for stamp in &scene.live_text {
                    paint_text(frame, origin_x, origin_y, stamp);
                }
            });
        });
        (stable, live)
    });
    if stable_hash != HASH_BASIS {
        renderer.draw_geometry(stable);
    }
    if live_hash != HASH_BASIS {
        renderer.draw_geometry(live);
    }
}

fn hash_icons(icons: &[IconStamp], origin_x: f32, origin_y: f32) -> u64 {
    let mut hash = HASH_BASIS;
    for stamp in icons {
        hash = hash_mix(hash, (stamp.cx - origin_x).to_bits() as u64);
        hash = hash_mix(hash, (stamp.cy - origin_y).to_bits() as u64);
        hash = hash_mix(hash, stamp.size.to_bits() as u64);
        hash = hash_mix(hash, stamp.icon.id() as u64);
        hash = hash_mix(
            hash,
            u32::from_le_bytes([stamp.color.r, stamp.color.g, stamp.color.b, stamp.color.a]) as u64,
        );
    }
    hash
}

fn paint_icons(renderer: &mut Renderer, bounds: Rectangle, origin_x: f32, origin_y: f32) {
    let icon_hash = SCENE.with(|scene| {
        let icons = &scene.borrow().icons;
        if icons.is_empty() {
            return None;
        }
        Some(hash_icons(icons, origin_x, origin_y))
    });
    let Some(icon_hash) = icon_hash else {
        return;
    };
    let size = Size::new(bounds.width.max(1.0), bounds.height.max(1.0));
    let geometry = LAYERS.with(|layer| {
        let layer = layer.borrow();
        if layer.icon_hash.get() != icon_hash {
            layer.icon_cache.clear();
            layer.icon_hash.set(icon_hash);
        }
        layer.icon_cache.draw(renderer, size, |frame| {
            SCENE.with(|scene| {
                let scene = scene.borrow();
                for stamp in &scene.icons {
                    stamp.icon.paint(
                        frame,
                        Point::new(stamp.cx - origin_x, stamp.cy - origin_y),
                        stamp.size,
                        stamp.color.into_iced(),
                    );
                }
            });
        })
    });
    renderer.draw_geometry(geometry);
}

fn note_text(stored: &Cell<u64>, hash: u64, cache: &Cache) {
    if stored.get() != hash {
        cache.clear();
        stored.set(hash);
        CACHE_MISSES.fetch_add(1, Ordering::Relaxed);
    } else {
        CACHE_HITS.fetch_add(1, Ordering::Relaxed);
    }
}

/// Root wrapper widget that clears per-frame scene buffers, draws `content`,
/// flushes the single quad batch + cached text/icon layers, syncs the Core
/// Animation overlay, and optionally notifies a present counter.
pub struct SceneRoot<'a, Message> {
    content: Element<'a, Message, Theme, Renderer>,
    on_present: Option<fn()>,
}

pub fn root<'a, Message: 'a>(
    content: Element<'a, Message, Theme, Renderer>,
    on_present: Option<fn()>,
) -> Element<'a, Message, Theme, Renderer> {
    SceneRoot {
        content,
        on_present,
    }
    .into()
}

impl<Message> Widget<Message, Theme, Renderer> for SceneRoot<'_, Message> {
    fn size(&self) -> Size<iced::Length> {
        self.content.as_widget().size()
    }

    fn tag(&self) -> widget::tree::Tag {
        self.content.as_widget().tag()
    }

    fn state(&self) -> widget::tree::State {
        self.content.as_widget().state()
    }

    fn children(&self) -> Vec<Tree> {
        self.content.as_widget().children()
    }

    fn diff(&self, tree: &mut Tree) {
        self.content.as_widget().diff(tree);
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content.as_widget_mut().layout(tree, renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn widget::Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(tree, layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        self.content.as_widget_mut().update(
            tree, event, layout, cursor, renderer, clipboard, shell, viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.content
            .as_widget()
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        begin_frame();
        super::overlay::begin_frame();
        self.content
            .as_widget()
            .draw(tree, renderer, theme, style, layout, cursor, viewport);
        flush(renderer, layout.bounds());
        super::overlay::sync();
        if let Some(on_present) = self.on_present {
            on_present();
        }
    }

    fn overlay<'a>(
        &'a mut self,
        tree: &'a mut Tree,
        layout: Layout<'a>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'a, Message, Theme, Renderer>> {
        self.content
            .as_widget_mut()
            .overlay(tree, layout, renderer, viewport, translation)
    }
}

impl<'a, Message: 'a> From<SceneRoot<'a, Message>> for Element<'a, Message, Theme, Renderer> {
    fn from(root: SceneRoot<'a, Message>) -> Self {
        Element::new(root)
    }
}
