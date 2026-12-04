//! Chrome widgets.
//!
//! This folder is the part that can leave the plugin. It talks to iced and
//! to nothing else in Sonomori: no parameters, no `Surface`, no scene batch.
//! The face turns a [`Gesture`] into a host parameter write.
//!
//! When this moves to its own crate, the `nice_plug_iced::iced` imports in
//! these files are the lines that change. The widgets stay as they are.

mod button;
mod caption;
mod hole;
mod knob;
mod panel;
mod tokens;

pub(super) use button::{ButtonContent, ButtonShape, Icon, button};
pub(super) use knob::{Gesture, KnobSize, Track, knob};
pub(super) use panel::panel;
/// The fit test reads these. The controls already use them inside the kit.
#[cfg(test)]
pub(super) use tokens::{BUTTON_RECT_HEIGHT, BUTTON_ROUND_SIZE, CAPTION_GAP, CAPTION_LINE};
pub(super) use tokens::{PALETTE, SPACE};
