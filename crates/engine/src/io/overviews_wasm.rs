//! The browser has no session folder: overviews are built in memory each time.

use super::{Engine, Path};

#[derive(Clone, Debug)]
pub(crate) enum Overviews {}

impl Overviews {
    pub(crate) fn of_session(_: &Path, _: &Engine) -> Option<Overviews> {
        None
    }
}
