//! Engraves scores: MusicXML in, pages out, by [Verovio](https://www.verovio.org) (LGPL-3.0; see this crate's README).
//! The web build has no engraver.

#[cfg(not(target_arch = "wasm32"))]
#[allow(unsafe_code)]
mod ffi;
mod page;
mod pdf;

pub use page::{Page, Paper, Sign, Staff};
pub use pdf::pdf;

/// An engraver, which keeps the score it was last given.
pub struct Engraver {
    #[cfg(not(target_arch = "wasm32"))]
    inner: ffi::Engraver,
}

impl Engraver {
    /// `None` when there is no memory for it, and in the web build.
    pub fn new() -> Option<Self> {
        #[cfg(not(target_arch = "wasm32"))]
        return ffi::Engraver::new().map(|inner| Self { inner });
        #[cfg(target_arch = "wasm32")]
        None
    }

    /// Lays a MusicXML score out on `paper`. How many pages it takes, or `None` when it can't be read.
    pub fn load(&mut self, xml: &str, paper: &Paper) -> Option<usize> {
        // The engraver's own unit is half the distance between two lines, 9 of its tenths of a millimetre when it isn't told.
        let unit = 9.0 * f64::from(paper.percent.clamp(40, 200)) / 100.0;
        let breaks = if xml.contains("<print new-system") { "encoded" } else { "auto" };
        let options = format!(
            r#"{{"pageWidth": {}, "pageHeight": {}, "unit": {unit:.2}, "breaks": "{breaks}", "footer": "none", "header": "auto",
            "svgTextAsPaths": true, "scale": 100, "mnumInterval": 0, "justifyVertically": false, "pageMarginTop": 100,
            "pageMarginLeft": 100, "pageMarginRight": 100, "pageMarginBottom": 100}}"#,
            paper.width.clamp(500, 20000),
            paper.height.clamp(500, 60000),
        );
        #[cfg(not(target_arch = "wasm32"))]
        return self.inner.load(&options, xml);
        #[cfg(target_arch = "wasm32")]
        {
            let _ = options;
            None
        }
    }

    /// Page `n` of the score, from 0.
    pub fn page(&mut self, n: usize) -> Option<Page> {
        #[cfg(not(target_arch = "wasm32"))]
        return Page::read(&self.inner.page(n)?);
        #[cfg(target_arch = "wasm32")]
        {
            let _ = n;
            None
        }
    }

    /// Every page of a score.
    pub fn pages(&mut self, xml: &str, paper: &Paper) -> Option<Vec<Page>> {
        let count = self.load(xml, paper)?;
        (0..count).map(|n| self.page(n)).collect()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests;
