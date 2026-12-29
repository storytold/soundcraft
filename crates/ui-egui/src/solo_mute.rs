//! Clicks on a track's Solo and Mute buttons, shared by the Edit window track headers, the Mix
//! window strips and the Output window strips. A plain click toggles the track. Alt (Option on macOS) sets every track to the
//! state the clicked one is switching to, so Alt-clicking a lit Solo clears every solo. Shift-click
//! adds or removes one solo without clearing the others, even in X-OR solo mode. Ctrl-click
//! (Command on macOS) on Solo toggles the track's Solo Safe. Record Enable and TrackInput take Alt
//! the same way, over the tracks that record (a Video track is switched off by it, never on), and
//! Alt-Shift on a selected track sets the selected ones. Ctrl-click (Command on macOS) on Record Enable
//! toggles the track's Record Safe, with Alt and Alt-Shift over the same tracks.

use egui::{Modifiers, Painter, Response, Stroke, Ui, pos2, vec2};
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

/// The sign on the Record button of a track in Record Safe: a ring with a line through it in place
/// of the red dot, so it doesn't rest on colour alone.
pub(crate) fn paint_record_safe(p: &Painter, center: egui::Pos2, radius: f32) {
    let t = Tokens::current();
    // Dimmer text is too faint on the Edit window's keys in Dark, most of all under the pointer.
    let stroke = Stroke::new(1.5, t.text);
    p.circle_stroke(center, radius, stroke);
    let d = vec2(radius, -radius) * std::f32::consts::FRAC_1_SQRT_2;
    p.line_segment([center - d, center + d], stroke);
}

/// Says "Record Safe" as the accessible description of the Record button `resp`.
pub(crate) fn describe_record_safe(resp: &Response) {
    let safe = crate::localization::text("Record Safe");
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

/// `track`'s Solo button `resp`, with the modifiers held: a click, or in Momentary mode (Options › Solo Mode) a solo that
/// lasts while the button is held.
pub(crate) fn solo_button(app: &mut SoundApp, track: TrackId, resp: &Response, mods: Modifiers) {
    let plain = !(mods.alt || mods.command || mods.shift);
    let momentary = app.engine.session().edit.solo_mode.contains("momentary");
    if momentary && plain && resp.is_pointer_button_down_on() && app.held_solo.is_none() {
        let soloed = app.engine.session().track(track).is_some_and(|t| t.mixer.solo);
        app.held_solo = Some((track, soloed));
        if !soloed {
            let _ = app.run("mix.solo", json!({"track": track.0, "value": true}));
        }
    } else if resp.clicked() && app.held_solo.is_none() {
        // The mouse let go again before it was seen to hold; a key holds nothing, and switches the solo.
        let brief = momentary && plain && resp.ctx.input(|i| i.pointer.any_released());
        if !brief {
            solo_click(app, track, mods);
        }
    }
}

/// Ends a solo held with the mouse once it is let go, wherever the pointer is. A track that was soloed before is not any more.
pub(crate) fn release_held_solo(app: &mut SoundApp, ctx: &egui::Context) {
    if app.held_solo.is_some()
        && !ctx.input(|i| i.pointer.any_down())
        && let Some((track, _)) = app.held_solo.take()
    {
        let _ = app.run("mix.solo", json!({"track": track.0, "value": false}));
    }
}

/// A click on `track`'s Mute button, with the modifiers held.
pub(crate) fn mute_click(app: &mut SoundApp, track: TrackId, mods: Modifiers) {
    let master = app.engine.session().track(track).is_some_and(|t| t.kind == TrackKind::Master);
    let _ = if mods.alt && !master {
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

/// The hover hint of a Record Enable button: [`record_input_hint`], after how to switch Record Safe.
pub(crate) fn record_hint(video: bool, safe: bool) -> String {
    let source = match (safe, cfg!(target_os = "macos")) {
        (false, false) => "Ctrl-click: Record Safe, so the track can't be record-enabled",
        (false, true) => "Cmd-click: Record Safe, so the track can't be record-enabled",
        (true, false) => "Record Safe: Ctrl-click to allow recording on this track",
        (true, true) => "Record Safe: Cmd-click to allow recording on this track",
    };
    format!("{}\n{}", crate::localization::text(source), record_input_hint(video))
}

/// Alt sets every track that records, Alt-Shift on a selected track the selected ones; mix groups add none.
/// A Video track records nothing: neither click switches it on, and on its own buttons they are plain
/// clicks. Switching off still takes it in, so a Video track armed by hand does not stay armed.
///
/// With Command (Ctrl) held on Record Enable, the same tracks go in or out of Record Safe instead.
pub(crate) fn record_input_click(app: &mut SoundApp, track: TrackId, mods: Modifiers, cmd: &str, lit: bool) {
    let s = app.engine.session();
    let record = cmd == "mix.record_arm";
    let safe = soundcraft_engine::record_safe::is_on(s, track);
    let (cmd, lit) = if record && mods.command { ("mix.record_safe", safe) } else { (cmd, lit) };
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
    // A refusal is on the status line already.
    let _ = match tracks {
        Some(tracks) => app.run(cmd, json!({"tracks": tracks, "value": !lit, "follow_groups": false})),
        None => app.run(cmd, json!({"track": track.0})),
    };
}

/// What the status line says when Record Enable (its button or its shortcut) finds only tracks in Record Safe.
pub(crate) fn record_safe_refusal() -> &'static str {
    crate::localization::text(if cfg!(target_os = "macos") {
        "In Record Safe: Cmd-click the Record button to allow recording"
    } else {
        "In Record Safe: Ctrl-click the Record button to allow recording"
    })
}
