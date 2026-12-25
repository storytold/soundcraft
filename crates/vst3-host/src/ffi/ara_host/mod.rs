//! ARA 2 host: the side of Audio Random Access that has nothing to do with VST3.
//!
//! An ARA plugin is not fed the sound of its track; it reads the recordings of the track's clips whenever it likes and
//! renders the clips itself, edited. A [`Document`] keeps the plugin's picture of one track: the recordings (audio
//! sources), one set of edits per clip (audio modifications), where each clip plays (playback regions), the tempo and
//! the meters. It stores and restores the plugin's edits, and answers its requests for samples.
//!
//! `ffi::ara` finds the plugin's [`Factory`] and binds its instances to the document. Everything here except [`Bound`]'s
//! list of clips happens on one thread, the one that made the document: the UI thread.

pub mod api;
mod document;
mod host;

pub use document::{Bound, Document, Role, collect_documents, lanes};
pub use host::{Factory, uninitialize_unused};

use std::ffi::{CStr, CString};

/// A C string of `s` without the NULs it may hold.
fn c_string(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

/// # Safety
/// `p` is null or a NUL-terminated string.
unsafe fn read_string(p: api::Str) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: the caller's promise.
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::undocumented_unsafe_blocks)]
mod tests;
