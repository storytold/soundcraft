//! MIDI input ports on Windows, through WinMM (`midiIn*`).
//!
//! SoundCraft reads MIDI input on Windows through this crate instead of midir, because of how a
//! connection is closed. A WinMM input handle only closes once the driver has given back every
//! SysEx buffer queued on it, and when its device went away the buffers may never come back:
//! `midiInClose` then fails, the handle stays open, and on some systems a new handle to the
//! port, once it is there again, receives nothing while the old one is open. The callback that
//! handle was opened with may also still be called. So closing ([`Input`]'s `Drop`):
//!
//! - stops and resets the handle, waits a bounded time for the buffers, unprepares them, and
//!   closes it, checking each result and trying again when the driver still holds buffers;
//! - frees what the callback uses only once the handle is closed, every buffer is back and the
//!   driver's last callback (`MIM_CLOSE`) came. Otherwise it keeps that memory for the rest of
//!   the process and logs why, once per connection; the callback finds it marked closed.
//!
//! A port whose handle could not be closed is marked ([`Port::is_stuck`]): opening it again in
//! this process would look connected and deliver nothing.
//!
//! SysEx is optional (`Input::open`'s `sysex`). When it is on, four 1 KiB buffers are queued and
//! a message is passed on in pieces, one per buffer the driver gives back (the first begins with
//! `F0`, the last ends with `F7`), the way midir's WinMM input does: the crate keeps no message of
//! its own and sets no size limit, so the receiver joins the pieces, bounds them, and knows when
//! the first one arrived. An invalid message (`MIM_LONGERROR`) passes nothing on. SoundCraft
//! opens its ports without SysEx for now (`soundcraft-playback`'s Windows `sys::connect`): it does
//! not record SysEx yet, and turning it on there comes with the recording of SysEx (#1972).
//!
//! This is one of SoundCraft's isolated `unsafe` crates: `unsafe` is denied crate-wide and
//! allowed only in the private `ffi` module (the WinMM calls and the callback). The close
//! decisions (`close`) and what becomes of a SysEx buffer the driver gives back (`sysex`) are
//! plain code, tested on every system (`close` against a stand-in for WinMM).
//! On other systems the crate has no ports and nothing to open.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

#[cfg(any(windows, test))]
mod close;

#[cfg(any(windows, test))]
mod list;

#[cfg(any(windows, test))]
mod sysex;

#[cfg(windows)]
#[allow(unsafe_code)]
mod ffi;

#[cfg(windows)]
pub use ffi::{Input, Port, ports};
