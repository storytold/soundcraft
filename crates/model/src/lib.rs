//! Compatibility facade for SoundCraft's shared session document crate.
//!
//! Engine and UI adapters depend on this name, while the wire schema, JSON reader/writer,
//! validation, and bundle format live in `craft-scraft-format`.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub use craft_scraft_format::*;

mod midi_input;
mod midi_output;
mod palette;

pub use midi_input::MidiInput;
pub use midi_output::{MidiOutput, same_midi_device};
pub use palette::{PALETTE_COLUMNS, PALETTE_LEN, PALETTE_ROWS, palette_color, palette_index_color};
