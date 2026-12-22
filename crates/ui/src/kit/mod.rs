//! Layer 2 — 3-Tier Customizable Widget Kit.
//!
//! - **Tier 1 (App-Wide Design Tokens):** [`Tokens`], [`TokenPreset`],
//!   [`Palette`], [`Space`], [`Radii`], [`Typography`], [`KnobMetrics`],
//!   [`ButtonMetrics`], [`FaderMetrics`].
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
pub mod switch;
pub mod tokens;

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
pub use switch::{
    Switch, SwitchPaintState, SwitchPainterFn, flat_switch_painter, recessed_switch_painter,
    switch,
};
pub use tokens::{
    BODY_SIZE, BUTTON_RECT_HEIGHT, BUTTON_ROUND_SIZE, BUTTON_SMALL_RECT_HEIGHT, ButtonMetrics,
    CAPTION_GAP, CAPTION_LINE, CAPTION_SIZE, DEFAULT_FONT, FADER_METRICS, FIGMA_HOLE, FaderMetrics,
    HEADING_SIZE, KnobMetrics, MONO_FONT, PALETTE, Palette, RADII, Radii, SPACE, SWITCH_METRICS,
    Space, SwitchMetrics, TYPOGRAPHY, TokenPreset, Tokens, Typography, metrics_fit,
};

impl Tokens {
    /// Builds a [`Panel`] pre-configured with these tokens.
    pub fn panel<'a, Message: 'a>(
        &self,
        content: impl Into<Element<'a, Message, iced::Theme, Renderer>>,
    ) -> Panel<'a, Message> {
        panel::panel(content).tokens(*self)
    }

    /// Builds a sized [`Panel`] pre-configured with these tokens.
    pub fn panel_sized<'a, Message: 'a>(
        &self,
        content: impl Into<Element<'a, Message, iced::Theme, Renderer>>,
        width: Length,
        height: Length,
    ) -> Panel<'a, Message> {
        panel::panel_sized(content, width, height).tokens(*self)
    }

    /// Builds a [`Button`] pre-configured with these tokens.
    pub fn button<Message: Clone + 'static>(
        &self,
        content: ButtonContent,
        shape: ButtonShape,
        size: ButtonSize,
        active: bool,
        on_press: Message,
    ) -> Button<Message> {
        button::button(content, shape, size, active, on_press).tokens(*self)
    }

    /// Builds a [`Knob`] pre-configured with these tokens.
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
        knob::knob(value, readout, name, size, track, on_gesture).tokens(*self)
    }

    /// Builds a [`Knob`] with an explicit [`KnobVariant`] pre-configured with these tokens.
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
        knob::knob_variant(value, readout, name, size, track, variant, on_gesture).tokens(*self)
    }

    /// Builds a vertical [`Fader`] pre-configured with these tokens.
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
        fader::fader(value, readout, name, height, on_gesture).tokens(*self)
    }

    /// Builds a binary [`Switch`] pre-configured with these tokens.
    pub fn switch<Message, F>(&self, checked: bool, on_toggle: F) -> Switch<Message, F>
    where
        Message: 'static,
        F: Fn(bool) -> Message + 'static,
    {
        switch::switch(checked, on_toggle).tokens(*self)
    }
}

#[cfg(test)]
mod invariant_tests {
    use super::*;

    fn assert_copy<T: Copy>() {}

    #[test]
    fn kit_tokens_styles_and_painters_are_copy() {
        assert_copy::<Tokens>();
        assert_copy::<Palette>();
        assert_copy::<Space>();
        assert_copy::<Radii>();
        assert_copy::<Typography>();
        assert_copy::<KnobMetrics>();
        assert_copy::<ButtonMetrics>();
        assert_copy::<FaderMetrics>();
        assert_copy::<SwitchMetrics>();
        assert_copy::<Skin>();
        assert_copy::<panel::Style>();
        assert_copy::<button::Style>();
        assert_copy::<knob::Style>();
        assert_copy::<fader::Style>();
        assert_copy::<switch::Style>();
        assert_copy::<ButtonPaintState>();
        assert_copy::<KnobPaintState>();
        assert_copy::<FaderPaintState>();
        assert_copy::<SwitchPaintState>();
        assert_copy::<ButtonPainterFn>();
        assert_copy::<KnobPainterFn>();
        assert_copy::<FaderPainterFn>();
        assert_copy::<SwitchPainterFn>();
    }
}
