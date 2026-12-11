//! The overlay card (ADR 0057): a small card at a corner of the screen that tells the user what
//! ssoxy is waiting for or needs from them, and its tests' pixel buffers.
//!
//! This crate draws and decides, and opens no window. A [`Scene`] holds the cards on screen. It is
//! given the time (a [`std::time::Duration`] since the overlay started, never read from a clock), so
//! an animation is a pure function of it, and renders them into a [`tiny_skia::Pixmap`] of premultiplied
//! RGBA pixels, which a window backend puts on screen. The tests compare those pixels with the golden
//! images in `tests/golden/` and never need a display.
//!
//! - [`model`]: what a card says ([`Card`], [`Phase`], [`ButtonKind`]).
//! - [`protocol`]: the JSON lines ssoxy and the overlay process exchange.
//! - [`scene`]: the cards on screen, their timing, and what a click or a key does.
//! - [`render`]: the pixels. [`layout`] places things for both the drawing and the clicks.
//! - [`text`], [`anim`], [`palette`]: the font and the cleaning of outside text, the easing, the colors.
pub mod anim;
pub mod layout;
pub mod model;
pub mod palette;
pub mod protocol;
pub mod render;
pub mod scene;
pub mod text;

pub use model::{ButtonKind, Card, Phase};
pub use palette::Palette;
pub use render::Options;
pub use scene::{Action, Scene};
