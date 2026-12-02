//! Chrome widgets.
//!
//! This folder is the part that can leave the plugin. It talks to iced and
//! to nothing else in Sonomori: no parameters, no `Surface`, no scene batch.
//! The face turns a [`Gesture`] into a host parameter write.
//!
//! When this moves to its own crate, the `nice_plug_iced::iced` imports in
//! these files are the lines that change. The widgets stay as they are.

mod caption;
mod hole;
mod knob;
mod panel;
mod tokens;

pub(super) use knob::{Gesture, KnobSize, Track, knob};
pub(super) use panel::panel;
pub(super) use tokens::{PALETTE, SPACE};
/// The fit test reads these. The knob already uses them inside the kit.
#[cfg(test)]
pub(super) use tokens::{CAPTION_GAP, CAPTION_LINE};
