//! The C interface of `cpp/engrave.cpp`.

use std::ffi::{CString, c_char};
use std::ptr::NonNull;
use std::sync::Once;

#[repr(C)]
struct Raw {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn orion_engrave_file(name: *const c_char, data: *const u8, length: i32);
    fn orion_engrave_new() -> *mut Raw;
    fn orion_engrave_free(e: *mut Raw);
    fn orion_engrave_load(e: *mut Raw, options: *const c_char, music: *const c_char) -> i32;
    fn orion_engrave_page(e: *mut Raw, n: i32) -> i32;
    fn orion_engrave_take(e: *const Raw, into: *mut u8, room: i32);
}

macro_rules! font {
    ($as:literal, $file:literal) => {
        ($as, include_bytes!(concat!("../cpp/verovio/data/fonts/", $file)))
    };
}

/// The signs and letters it writes with. Of the music fonts, the parts it uses.
static FONTS: [(&std::ffi::CStr, &[u8]); 10] = [
    font!(c"Leipzig.woff2", "Leipzig_subset.woff2"),
    font!(c"Leipzig_subset.woff2", "Leipzig_subset.woff2"),
    font!(c"Leipzig_metadata.json", "Leipzig_metadata.json"),
    font!(c"Bravura.woff2", "Bravura_subset.woff2"),
    font!(c"Bravura_subset.woff2", "Bravura_subset.woff2"),
    font!(c"Bravura_metadata.json", "Bravura_metadata.json"),
    font!(c"Tinos-Regular.woff2", "Tinos-Regular.woff2"),
    font!(c"Tinos-Italic.woff2", "Tinos-Italic.woff2"),
    font!(c"Tinos-Bold.woff2", "Tinos-Bold.woff2"),
    font!(c"Tinos-BoldItalic.woff2", "Tinos-BoldItalic.woff2"),
];

/// An engraver, with the score it was last given.
pub struct Engraver(NonNull<Raw>);

// SAFETY: it holds nothing of the thread that made it, and every use takes it whole.
unsafe impl Send for Engraver {}

impl Drop for Engraver {
    fn drop(&mut self) {
        // SAFETY: the pointer is from `orion_engrave_new`, and nothing uses it after this.
        unsafe { orion_engrave_free(self.0.as_ptr()) }
    }
}

impl Engraver {
    /// `None` when there is no memory for it.
    pub fn new() -> Option<Self> {
        static READY: Once = Once::new();
        READY.call_once(|| {
            for (name, data) in FONTS {
                // SAFETY: the name ends with a zero, and `length` bytes of `data` are copied before it returns.
                unsafe { orion_engrave_file(name.as_ptr(), data.as_ptr(), i32::try_from(data.len()).unwrap_or(0)) }
            }
        });
        // SAFETY: takes nothing; a null pointer means it failed.
        NonNull::new(unsafe { orion_engrave_new() }).map(Self)
    }

    /// Lays a MusicXML or MEI score out with Verovio's `options`, as JSON. How many pages it takes, or `None` when it can't be read.
    pub fn load(&mut self, options: &str, music: &str) -> Option<usize> {
        let (options, music) = (CString::new(options).ok()?, CString::new(music).ok()?);
        // SAFETY: the pointer is from `orion_engrave_new` and lives as long as `self`; both texts end with a zero and are copied.
        usize::try_from(unsafe { orion_engrave_load(self.0.as_ptr(), options.as_ptr(), music.as_ptr()) }).ok()
    }

    /// Page `n` of the score, from 0, as SVG.
    pub fn page(&mut self, n: usize) -> Option<String> {
        let n = i32::try_from(n).ok()?.checked_add(1)?;
        // SAFETY: as in `load`; a page that isn't there comes back empty.
        let length = unsafe { orion_engrave_page(self.0.as_ptr(), n) };
        let mut text = vec![0u8; usize::try_from(length).ok().filter(|l| *l > 0)?];
        // SAFETY: as in `load`; it writes at most `length` bytes, which `text` has.
        unsafe { orion_engrave_take(self.0.as_ptr(), text.as_mut_ptr(), length) }
        String::from_utf8(text).ok()
    }
}
