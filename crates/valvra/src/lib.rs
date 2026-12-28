//! The sound of [Valvra](https://github.com/hwangtab/valvra): models of tube stages, transformers, their power supply, tape
//! and compressors. GPL-3.0, unlike the rest of the app; see this crate's README. The web build has none of it.

#[cfg(not(target_arch = "wasm32"))]
#[allow(unsafe_code)]
mod ffi;

#[cfg(not(target_arch = "wasm32"))]
pub use ffi::{Meters, Valvra};
