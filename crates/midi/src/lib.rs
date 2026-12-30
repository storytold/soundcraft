//! Orion-Studio MIDI.
//!
//! - [`Note`], [`CtrlEvent`], [`SysExEvent`] and [`Sequence`]: the MIDI content of a region / track, in ticks at
//!   [`PPQ`] (960) ticks per quarter note; [`read_smf`] / [`write_smf`]: Standard MIDI File import
//!   and export, and [`read_smf_lenient`] for files that are slightly damaged. These come from
//!   `craft-midi` in craft-libs, shared with the other Craft apps, and are re-exported so the rest
//!   of Orion-Studio names them from here.
//! - [`ops`]: MIDI editing operations (quantize, transpose, velocity, duration, split).
//! - [`harmony`]: scales, chords and their names; [`feel`]: humanizing and grooves.
//! - [`is_muted`] and [`set_muted`]: a note kept in its place but not played.
//! - [`note_name`], [`gm_drum_name`], [`gm_program_name`]: display names.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod feel;
pub mod harmony;
mod mute;
mod names;
pub mod ops;
mod rng;

pub use craft_midi::{
    CtrlEvent, CtrlKind, LenientRead, MAX_EVENTS, MAX_SYSEX_BYTES, MAX_TRACKS, MidiError, Note, PPQ, Sequence, Smf, SmfTrack, SysExEvent, read_smf,
    read_smf_lenient, write_smf,
};
pub use mute::{is_muted, release_velocity, set_muted};
pub use names::{gm_drum_name, gm_program_name, note_name, set_middle_c};
pub use rng::XorShift;
