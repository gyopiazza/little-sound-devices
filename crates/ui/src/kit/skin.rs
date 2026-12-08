//! Full visual skins: design tokens paired with default widget style functions
//! and custom painters.
//!
//! When a plugin only changes colors, typography, spacing, or radii, [`Tokens`]
//! alone is enough. When a plugin (or a runtime switcher) also wants to change
//! *how* controls are painted — e.g. swapping recessed hardware knobs for flat
//! arc dials and borderless cards — [`Skin`] bundles all of those choices into
//! one `const`-constructible `Copy` struct so `view()` does not have to repeat
//! `.style(...)` and `.painter(...)` on every widget.

use nice_plug_iced::iced::{self, Element, Length, Renderer};

use super::button::{
    self, Button, ButtonContent, ButtonPainterFn, ButtonShape, ButtonSize, recessed_button_painter,
};
use super::caption;
use super::fader::{self, Fader, FaderPainterFn, recessed_fader_painter};
use super::knob::{
    self, Gesture, Knob, KnobPainterFn, KnobSize, KnobVariant, Track, recessed_knob_painter,
};
use super::panel::{self, Panel};
use super::switch::{self, Switch, SwitchPainterFn, recessed_switch_painter};
use super::tokens::Tokens;

/// Complete visual skin combining Tier 1 [`Tokens`], Tier 2 per-widget
/// default style functions, and Tier 3 painters.
#[derive(Clone, Copy)]
pub struct Skin {
    pub tokens: Tokens,
    pub panel_style: fn(&Tokens) -> panel::Style,
    pub button_style: fn(&Tokens, button::Status) -> button::Style,
    pub button_painter: ButtonPainterFn,
    pub knob_style: fn(&Tokens, knob::Status) -> knob::Style,
    pub knob_painter: KnobPainterFn,
    pub fader_style: fn(&Tokens, fader::Status) -> fader::Style,
    pub fader_painter: FaderPainterFn,
    pub switch_style: fn(&Tokens, switch::Status) -> switch::Style,
    pub switch_painter: SwitchPainterFn,
}

impl Skin {
    /// Default skin matching [`Tokens::DEFAULT`] and the built-in recessed
    /// hardware painters.
    pub const DEFAULT: Self = Self {
        tokens: Tokens::DEFAULT,
        panel_style: panel::default_style,
        button_style: button::default_style,
        button_painter: recessed_button_painter,
        knob_style: knob::default_style,
        knob_painter: recessed_knob_painter,
        fader_style: fader::default_style,
        fader_painter: recessed_fader_painter,
        switch_style: switch::default_style,
        switch_painter: recessed_switch_painter,
    };

    /// Wraps custom [`Tokens`] with the built-in default widget styles and
    /// painters.
    pub const fn from_tokens(tokens: Tokens) -> Self {
        Self {
            tokens,
            ..Self::DEFAULT
        }
    }

    /// Root window background/text style derived from `self.tokens`.
    pub const fn window_style(&self) -> iced::theme::Style {
        iced::theme::Style {
            background_color: self.tokens.palette.canvas,
            text_color: self.tokens.palette.text,
        }
    }

    /// Builds a [`Panel`] with this skin's tokens and default panel style.
    pub fn panel<'a, Message: 'a>(
        &self,
        content: impl Into<Element<'a, Message, iced::Theme, Renderer>>,
    ) -> Panel<'a, Message> {
        let style_fn = self.panel_style;
        panel::panel(content).tokens(self.tokens).style(style_fn)
    }

    /// Builds a sized [`Panel`] with this skin's tokens and default panel style.
    pub fn panel_sized<'a, Message: 'a>(
        &self,
        content: impl Into<Element<'a, Message, iced::Theme, Renderer>>,
        width: Length,
        height: Length,
    ) -> Panel<'a, Message> {
        let style_fn = self.panel_style;
        panel::panel_sized(content, width, height)
            .tokens(self.tokens)
            .style(style_fn)
    }

    /// Builds a [`Button`] with this skin's tokens, style, and painter.
    pub fn button<Message: Clone + 'static>(
        &self,
        content: ButtonContent,
        shape: ButtonShape,
        size: ButtonSize,
        active: bool,
        on_press: Message,
    ) -> Button<Message> {
        let style_fn = self.button_style;
        button::button(content, shape, size, active, on_press)
            .tokens(self.tokens)
            .style(style_fn)
            .painter(self.button_painter)
    }

    /// Builds a vertical [`Fader`] with this skin's tokens, style, and painter.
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
        fader::fader(value, readout, name, height, on_gesture)
            .tokens(self.tokens)
            .style_fn(self.fader_style)
            .painter(self.fader_painter)
    }

    /// Builds a binary [`Switch`] with this skin's tokens, style, and painter.
    pub fn switch<Message, F>(&self, checked: bool, on_toggle: F) -> Switch<Message, F>
    where
        Message: 'static,
        F: Fn(bool) -> Message + 'static,
    {
        switch::switch(checked, on_toggle)
            .tokens(self.tokens)
            .style_fn(self.switch_style)
            .painter(self.switch_painter)
    }

    /// Builds a [`Knob`] with this skin's tokens, style, and painter.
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
        knob::knob(value, readout, name, size, track, on_gesture)
            .tokens(self.tokens)
            .style(self.knob_style)
            .painter(self.knob_painter)
    }

    /// Builds a [`Knob`] with an explicit [`KnobVariant`], using this skin's
    /// tokens, style, and painter.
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
        knob::knob_variant(value, readout, name, size, track, variant, on_gesture)
            .tokens(self.tokens)
            .style(self.knob_style)
            .painter(self.knob_painter)
    }

    /// Builds a caption label styled with this skin's tokens.
    pub fn label<'a, Message: 'a>(
        &self,
        text: impl Into<String>,
    ) -> Element<'a, Message, iced::Theme, Renderer> {
        caption::label(text, &self.tokens)
    }

    /// Builds a caption value readout styled with this skin's tokens.
    pub fn value<'a, Message: 'a>(
        &self,
        text: impl Into<String>,
    ) -> Element<'a, Message, iced::Theme, Renderer> {
        caption::value(text, &self.tokens)
    }
}

impl Default for Skin {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kit::{KnobPaintState, Palette, Radii};
    use nice_plug_iced::iced::widget::canvas;
    use nice_plug_iced::iced::{Color, Size};

    fn flat_panel(tokens: &Tokens) -> panel::Style {
        panel::Style {
            stroke_width: 0.0,
            ..panel::default_style(tokens)
        }
    }

    fn minimal_knob_painter(
        _frame: &mut canvas::Frame,
        _bounds: Size,
        _state: KnobPaintState,
        _tokens: &Tokens,
        _style: knob::Style,
    ) {
    }

    #[test]
    fn skin_bundles_tokens_styles_and_painters() {
        const ACCENT: Color = Color::from_rgb(0.2, 0.8, 0.6);
        const FLAT_SKIN: Skin = Skin {
            tokens: Tokens {
                palette: Palette {
                    accent: ACCENT,
                    ..Tokens::DEFAULT.palette
                },
                radii: Radii { panel: 2.0 },
                ..Tokens::DEFAULT
            },
            panel_style: flat_panel,
            knob_painter: minimal_knob_painter,
            ..Skin::DEFAULT
        };

        assert_eq!(FLAT_SKIN.tokens.palette.accent, ACCENT);
        assert_eq!((FLAT_SKIN.panel_style)(&FLAT_SKIN.tokens).stroke_width, 0.0);
        assert_eq!(
            FLAT_SKIN.window_style().background_color,
            FLAT_SKIN.tokens.palette.canvas
        );

        let _p: Element<'static, (), iced::Theme, Renderer> =
            FLAT_SKIN.panel(FLAT_SKIN.label("FILTER")).into();
        let _b: Element<'static, (), iced::Theme, Renderer> = FLAT_SKIN
            .button(
                ButtonContent::Text("ON".into()),
                ButtonShape::Rect,
                ButtonSize::Regular,
                true,
                (),
            )
            .into();
        let _k: Element<'static, (), iced::Theme, Renderer> = FLAT_SKIN
            .knob(0.5, "50%", "CUTOFF", KnobSize::Small, Track::Ticks, |_| ())
            .into();
        let _f: Element<'static, (), iced::Theme, Renderer> = FLAT_SKIN
            .fader(0.5, "50%", "DECAY", 88.0, |_| ())
            .into();
        let _s: Element<'static, (), iced::Theme, Renderer> = FLAT_SKIN
            .switch(true, |_| ())
            .labels("Mono", "Poly")
            .into();
    }

    #[test]
    fn from_tokens_keeps_default_painters() {
        let custom = Skin::from_tokens(Tokens {
            radii: Radii { panel: 10.0 },
            ..Tokens::DEFAULT
        });
        assert_eq!(custom.tokens.radii.panel, 10.0);
        assert_eq!((custom.panel_style)(&custom.tokens).radius, 10.0);
    }
}
