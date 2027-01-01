//! The browser has no session folder: overviews are built in memory each time.

use super::{Engine, Path};

/// Nothing is written, so there is nothing to wait for.
pub fn finish_overviews(_: std::time::Duration) -> bool {
    true
}

#[derive(Clone, Debug)]
pub(crate) enum Overviews {}

impl Overviews {
    pub(crate) fn of_session(_: &Path, _: &Engine) -> Option<Overviews> {
        None
    }
    pub(crate) fn beside(self, _: &Path) -> Option<Overviews> {
        None
    }
}
