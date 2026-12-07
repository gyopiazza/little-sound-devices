//! Layer 2 — 3-Tier Themeable Widget Kit.
//!
//! - **Tier 1 (App-Wide Design Tokens):** [`Theme`], [`Palette`], [`Space`],
//!   [`Radii`], [`Typography`], [`KnobMetrics`], [`ButtonMetrics`],
//!   [`FaderMetrics`].
//! - **Tier 2 (Per-Widget Style Overrides):** `.style(...)` on [`Panel`],
//!   [`Button`], [`Knob`], and [`Fader`].
//! - **Tier 3 (Swappable Painters):** `.painter(...)` on [`Button`], [`Knob`],
//!   and [`Fader`] via [`ButtonPainterFn`], [`KnobPainterFn`], and
//!   [`FaderPainterFn`].

pub mod button;
pub mod caption;
pub mod fader;
pub mod hole;
pub mod knob;
pub mod panel;
pub mod skin;
pub mod skins;
pub mod theme;
pub mod themes;

use nice_plug_iced::iced::{self, Element, Length, Renderer};

pub use button::{
    Button, ButtonContent, ButtonPaintState, ButtonPainterFn, ButtonShape, ButtonSize, button,
    flat_button_painter, recessed_button_painter,
};
pub use fader::{
    Fader, FaderPaintState, FaderPainterFn, fader, recessed_fader_painter, ring_fader_painter,
};
pub use knob::{
    Gesture, Knob, KnobPaintState, KnobPainterFn, KnobSize, KnobVariant, Track, knob, knob_variant,
    recessed_knob_painter,
};
pub use panel::{Panel, panel, panel_sized};
pub use skin::Skin;
pub use theme::{
    BUTTON_RECT_HEIGHT, BUTTON_ROUND_SIZE, BUTTON_SMALL_RECT_HEIGHT, ButtonMetrics, CAPTION_GAP,
    CAPTION_LINE, CAPTION_SIZE, FADER_METRICS, FIGMA_HOLE, FaderMetrics, KnobMetrics, PALETTE,
    Palette, RADII, Radii, SPACE, Space, Theme, Typography, metrics_fit,
};

impl Theme {
    /// Builds a [`Panel`] pre-configured with this theme.
    pub fn panel<'a, Message: 'a>(
        &self,
        content: impl Into<Element<'a, Message, iced::Theme, Renderer>>,
    ) -> Panel<'a, Message> {
        panel::panel(content).theme(*self)
    }

    /// Builds a sized [`Panel`] pre-configured with this theme.
    pub fn panel_sized<'a, Message: 'a>(
        &self,
        content: impl Into<Element<'a, Message, iced::Theme, Renderer>>,
        width: Length,
        height: Length,
    ) -> Panel<'a, Message> {
        panel::panel_sized(content, width, height).theme(*self)
    }

    /// Builds a [`Button`] pre-configured with this theme.
    pub fn button<Message: Clone + 'static>(
        &self,
        content: ButtonContent,
        shape: ButtonShape,
        size: ButtonSize,
        active: bool,
        on_press: Message,
    ) -> Button<Message> {
        button::button(content, shape, size, active, on_press).theme(*self)
    }

    /// Builds a [`Knob`] pre-configured with this theme.
    pub fn knob<Message, F>(
        &self,
        value: f32,
        readout: impl Into<String>,
        name: impl Into<String>,
        size: KnobSize,
        track: Track,
        on_gesture: F,
    ) -> Knob<Message, F>
    where
        Message: 'static,
        F: Fn(Gesture) -> Message + 'static,
    {
        knob::knob(value, readout, name, size, track, on_gesture).theme(*self)
    }

    /// Builds a [`Knob`] with an explicit [`KnobVariant`] pre-configured with this theme.
    pub fn knob_variant<Message, F>(
        &self,
        value: f32,
        readout: impl Into<String>,
        name: impl Into<String>,
        size: KnobSize,
        track: Track,
        variant: KnobVariant,
        on_gesture: F,
    ) -> Knob<Message, F>
    where
        Message: 'static,
        F: Fn(Gesture) -> Message + 'static,
    {
        knob::knob_variant(value, readout, name, size, track, variant, on_gesture).theme(*self)
    }

    /// Builds a vertical [`Fader`] pre-configured with this theme.
    pub fn fader<Message, F>(
        &self,
        value: f32,
        readout: impl Into<String>,
        name: impl Into<String>,
        height: f32,
        on_gesture: F,
    ) -> Fader<Message, F>
    where
        Message: 'static,
        F: Fn(Gesture) -> Message + 'static,
    {
        fader::fader(value, readout, name, height, on_gesture).theme(*self)
    }
}
