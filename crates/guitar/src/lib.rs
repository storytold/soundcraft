//! The guitar rig's engine: a chain of amplifiers, pedals, cabinets and effects, from
//! [Soundshed Guitar](https://github.com/webprofusion/soundshed-guitar). AGPL-3.0, unlike the rest of the app; see this
//! crate's README. The web build has none of it.

#[cfg(not(target_arch = "wasm32"))]
#[allow(unsafe_code)]
mod ffi;

#[cfg(not(target_arch = "wasm32"))]
pub use ffi::{Remote, Rig, catalog};
