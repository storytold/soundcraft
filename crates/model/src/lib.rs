//! Compatibility facade for SoundCraft's shared session document crate.
//!
//! Engine and UI adapters depend on this name, while the wire schema, JSON reader/writer,
//! validation, and bundle format live in `craft-scraft-format`.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

mod instrument;
mod live;
mod midi_input;
mod midi_output;
mod palette;

pub use craft_scraft_format::*;

pub use instrument::{INSTRUMENT_AUTO_SLOT, TrackPlugins, auto_param_label, parse_auto_param};
pub use live::{LivePlugins, LiveSlot};
pub use midi_input::{MidiInput, is_control_port};
pub use midi_output::MidiOutput;
pub use palette::{PALETTE_COLUMNS, PALETTE_LEN, PALETTE_ROWS, palette_color, palette_index_color};

/// Session switch for a relative volume pass, independent of automation mode.
pub const VOLUME_TRIM_PREFIX: &str = "mix.volume_trim.";

pub fn supports_volume_trim(track: &Track) -> bool {
    matches!(track.kind, TrackKind::Audio | TrackKind::Aux | TrackKind::Instrument)
}

/// The audio callback checks Write tracks once per block. Use the indexed
/// flag lookup without allocating a String or scanning every track's flags.
pub fn volume_trim_enabled(session: &Session, track: &Track) -> bool {
    use std::io::Write;
    if !supports_volume_trim(track) {
        return false;
    }
    if track.mixer.automation_mode == AutomationMode::Trim {
        return true;
    }
    let mut buf = [0u8; VOLUME_TRIM_PREFIX.len() + 20]; // decimal u64
    let mut out = &mut buf[..];
    if write!(out, "{VOLUME_TRIM_PREFIX}{}", track.id.0).is_err() {
        return false;
    }
    let remaining = out.len();
    std::str::from_utf8(&buf[..buf.len() - remaining]).is_ok_and(|key| session.edit.flag(key))
}
