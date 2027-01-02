//! Compatibility facade for SoundCraft's shared session document crate.
//!
//! Engine and UI adapters depend on this name, while the wire schema, JSON reader/writer,
//! validation, and bundle format live in `craft-scraft-format`.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

mod automation_kind;
mod instrument;
mod live;
mod midi_input;
mod midi_output;
mod palette;
mod zoom_mode;

pub use automation_kind::AutomationKind;
pub use craft_scraft_format::*;
pub use instrument::{INSTRUMENT_AUTO_SLOT, TrackPlugins, auto_param_label, parse_auto_param};
pub use live::{LivePlugins, LiveSlot};
pub use midi_input::{MidiInput, is_control_port, is_mixer_cc};
pub use midi_output::{MidiOutput, same_midi_device};
pub use palette::{PALETTE_COLUMNS, PALETTE_LEN, PALETTE_ROWS, palette_color, palette_index_color};
pub use zoom_mode::ZoomMode;
