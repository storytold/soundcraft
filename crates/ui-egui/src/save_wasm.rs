//! The browser has no threads and holds all audio in memory: every save runs at once.

use crate::SoundApp;
use serde_json::Value;

#[derive(Default)]
pub struct Saves;

impl Saves {
    pub fn busy(&self) -> bool {
        false
    }
}

pub(crate) fn start(_: &mut SoundApp, _: &str, _: &Value) -> bool {
    false
}

pub(crate) fn already_saving(_: &mut SoundApp, _: &str) -> bool {
    false
}

pub(crate) fn wait_for(_: &mut SoundApp, _: &str, _: &Value) -> bool {
    false
}

pub(crate) fn quit_waits(_: &mut SoundApp) -> bool {
    false
}

pub(crate) fn refuses_session_switch(_: &mut SoundApp) -> bool {
    false
}

pub(crate) fn at_once<T>(app: &mut SoundApp, f: impl FnOnce(&mut SoundApp) -> T) -> T {
    f(app)
}

pub(crate) fn step(_: &mut SoundApp, _: &egui::Context) {}

pub(crate) fn show(_: &mut SoundApp, _: &egui::Context) {}

pub(crate) fn cancel_saves(_: &mut SoundApp) {}
