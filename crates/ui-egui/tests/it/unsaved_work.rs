//! Recovering unsaved work while other tests of this program run.
//!
//! A child process that another test starts (fontconfig's `fc-match`) holds copies of this process's open files until it
//! execs, so an autosave lock released a moment ago can still look taken. The work is hidden or refused until then.

use soundcraft_engine::autosave::{Leftover, leftovers};
use soundcraft_ui_egui::SoundApp;
use std::path::Path;
use std::time::{Duration, Instant};

fn until<T>(mut done: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(done) = done() {
            return done;
        }
        assert!(Instant::now() < end, "the unsaved work stayed locked");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The newest unsaved work under `root`.
pub(crate) fn leftover(root: &Path) -> Leftover {
    until(|| leftovers(root).into_iter().next())
}

/// Recovers it with `recover`, again while its lock looks taken. Any other failure is the test's.
pub(crate) fn recover_with(root: &Path, mut recover: impl FnMut(&Leftover) -> Result<(), String>) {
    let left = leftover(root);
    until(|| match recover(&left) {
        Err(why) if why.contains("another SoundCraft is recovering it") => None,
        done => {
            done.unwrap();
            Some(())
        }
    });
}

/// [`recover_with`], in the window.
pub(crate) fn recover_in(app: &mut SoundApp, root: &Path) {
    recover_with(root, |left| {
        app.ui.status.clear();
        app.recover(left);
        // A refused one is offered again.
        app.leftovers.retain(|l| l != left);
        if app.ui.status.starts_with("Couldn't recover") { Err(app.ui.status.clone()) } else { Ok(()) }
    });
}
