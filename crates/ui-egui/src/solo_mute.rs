//! Clicks on a track's Solo and Mute buttons, shared by the Edit window track headers and the Mix
//! window strips. A plain click toggles the track. Alt (Option on macOS) sets every track to the
//! state the clicked one is switching to, so Alt-clicking a lit Solo clears every solo. Shift-click
//! adds or removes one solo without clearing the others, even in X-OR solo mode. Ctrl-click
//! (Command on macOS) on Solo toggles the track's Solo Safe.

use egui::Modifiers;
use serde_json::json;
use soundcraft_model::{TrackId, TrackKind};

use crate::SoundApp;

/// Every track a Solo or Mute button can change: all but the master.
fn all_tracks(app: &SoundApp) -> Vec<u64> {
    app.engine.session().tracks.iter().filter(|t| t.kind != TrackKind::Master).map(|t| t.id.0).collect()
}

/// A click on `track`'s Solo button, with the modifiers held.
pub(crate) fn solo_click(app: &mut SoundApp, track: TrackId, mods: Modifiers) {
    let soloed = app.engine.session().track(track).is_some_and(|t| t.mixer.solo);
    let _ = if mods.alt {
        let tracks = all_tracks(app);
        app.run("mix.solo", json!({"tracks": tracks, "value": !soloed, "exclusive": false}))
    } else if mods.command {
        app.run("mix.solo_safe", json!({"track": track.0}))
    } else if mods.shift {
        app.run("mix.solo", json!({"track": track.0, "exclusive": false}))
    } else {
        app.run("mix.solo", json!({"track": track.0}))
    };
}

/// A click on `track`'s Mute button, with the modifiers held.
pub(crate) fn mute_click(app: &mut SoundApp, track: TrackId, mods: Modifiers) {
    let _ = if mods.alt {
        let muted = app.engine.session().track(track).is_some_and(|t| t.mixer.mute);
        let tracks = all_tracks(app);
        app.run("mix.mute", json!({"tracks": tracks, "value": !muted}))
    } else {
        app.run("mix.mute", json!({"track": track.0}))
    };
}
