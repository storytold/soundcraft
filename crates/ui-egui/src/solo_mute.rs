//! Clicks on a track's Solo and Mute buttons, shared by the Edit window track headers, the Mix
//! window strips and the Output window strips. A plain click toggles the track. Alt (Option on macOS) sets every track to the
//! state the clicked one is switching to, so Alt-clicking a lit Solo clears every solo. Shift-click
//! adds or removes one solo without clearing the others, even in X-OR solo mode. Ctrl-click
//! (Command on macOS) on Solo toggles the track's Solo Safe. Record Enable and TrackInput take Alt
//! the same way, over the tracks that record (a Video track is switched off by it, never on), and
//! Alt-Shift on a selected track sets the selected ones.

use egui::{Modifiers, Response, Stroke, Ui, pos2};
use serde_json::json;
use soundcraft_model::{TrackId, TrackKind};

use crate::{SoundApp, theme::Tokens};

/// Marks a Solo button whose track is Solo Safe: a bar under the badge, in the badge's own ink (so
/// it shows lit or unlit, and colour is not the signal), and "Solo Safe" as the button's
/// accessible description. `lit` is whether the button is drawn lit.
pub(crate) fn mark_solo_safe(ui: &Ui, resp: &Response, lit: bool) {
    let t = Tokens::current();
    let r = resp.rect;
    let y = r.center().y + r.height() * 0.32;
    let half = (r.width() * 0.22).max(3.5);
    let ink = if lit { t.text_dark } else { t.text };
    ui.painter().line_segment([pos2(r.center().x - half, y), pos2(r.center().x + half, y)], Stroke::new(1.5, ink));
    let safe = crate::localization::text("Solo Safe");
    resp.ctx.accesskit_node_builder(resp.id, |node| node.set_description(safe));
}

/// Every track a Solo or Mute button can change: all but the master. Hidden and inactive tracks are
/// included, so Alt-clicking a lit Solo clears a solo nobody can see, which would otherwise keep every
/// other track silent.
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

/// The hover hint of a Record Enable or TrackInput button; `video` is whether its track is a Video
/// track, where Alt and Alt-Shift act as a plain click.
pub(crate) fn record_input_hint(video: bool) -> String {
    let source = if video {
        "Alt-click and Alt-Shift-click: same as a plain click, mix groups still apply"
    } else {
        "Alt-click: all tracks · Alt-Shift-click: selected tracks · Video tracks are not switched on"
    };
    crate::localization::text(source).to_string()
}

/// Alt sets every track that records, Alt-Shift on a selected track the selected ones; mix groups add none.
/// A Video track records nothing: neither click switches it on, and on its own buttons they are plain
/// clicks. Switching off still takes it in, so a Video track armed by hand does not stay armed.
pub(crate) fn record_input_click(app: &mut SoundApp, track: TrackId, mods: Modifiers, cmd: &str, lit: bool) {
    let s = app.engine.session();
    let video = |id: &TrackId| s.track(*id).is_some_and(|t| t.kind == TrackKind::Video);
    let records = |id: &TrackId| s.track(*id).is_some_and(|t| t.kind.has_playlist()) && (lit || !video(id));
    let tracks: Option<Vec<u64>> = if !mods.alt || video(&track) {
        None
    } else if !mods.shift {
        Some(s.tracks.iter().map(|t| t.id).filter(records).map(|id| id.0).collect())
    } else if s.edit.selected_tracks.contains(&track) {
        Some(s.edit.selected_tracks.iter().filter(|id| records(id)).map(|id| id.0).collect())
    } else {
        None
    };
    let _ = match tracks {
        Some(tracks) => app.run(cmd, json!({"tracks": tracks, "value": !lit, "follow_groups": false})),
        None => app.run(cmd, json!({"track": track.0})),
    };
}
