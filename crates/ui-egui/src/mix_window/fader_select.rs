//! Strips selected in the mixer to work on together: Ctrl-click (Command on a Mac) anywhere on a strip that isn't a control, on
//! its name or on its fader adds it or takes it out, Shift-click adds those up to it. A fader then moves theirs, each keeping
//! its distance to the others, and Mute, Solo, Input and Record switch on all of them. A plain click selects one strip alone.
//! They are selected as tracks too; tracks selected in the Edit window don't work together until the mixer picks them.

use super::find;
use crate::SoundApp;
use crate::theme::Tokens;
use egui::{Modifiers, Rect, Sense, Stroke, StrokeKind, Ui};
use serde_json::json;
use soundcraft_model::TrackId;

#[derive(Debug, Default)]
pub(crate) struct FaderSelection {
    /// The session they are in.
    session: u64,
    tracks: Vec<TrackId>,
}

/// Whether `track`'s strip is one of those that work together: picked in the mixer, and still selected.
pub(crate) fn contains(app: &SoundApp, track: TrackId) -> bool {
    let picked = &app.fader_selection;
    picked.session == app.engine.session_serial() && picked.tracks.contains(&track) && app.engine.session().edit.selected_tracks.contains(&track)
}

/// The other strips that follow `lead`'s: none unless it is selected itself.
pub(crate) fn along_with(app: &SoundApp, lead: TrackId) -> Vec<TrackId> {
    if !contains(app, lead) {
        return Vec::new();
    }
    app.fader_selection.tracks.iter().copied().filter(|t| *t != lead && contains(app, *t)).collect()
}

/// A click on `track`'s strip with `mods` held.
pub(super) fn click(app: &mut SoundApp, track: TrackId, mods: Modifiers) {
    // Shift adds only strips on screen, not ones Find or Spill left out between them.
    let shown = find::shown(app.engine.session(), &app.mix_find);
    crate::edit_window::click_track(app, track, mods, |_, t| shown.contains(&t.id));
    let together = (mods.command || mods.shift) && !mods.alt;
    let tracks = if together { app.engine.session().edit.selected_tracks.clone() } else { Vec::new() };
    app.fader_selection = FaderSelection { session: app.engine.session_serial(), tracks };
}

/// The modifiers as the mouse button had them: on a slow frame the key may be up already.
fn at_button(ui: &Ui) -> Modifiers {
    ui.input(|i| {
        let held = i.events.iter().rev().find_map(|e| match e {
            egui::Event::PointerButton { button: egui::PointerButton::Primary, modifiers, .. } => Some(*modifiers),
            _ => None,
        });
        held.unwrap_or(i.modifiers)
    })
}

/// The strip itself, under its controls: a click anywhere else on it selects it, and a right-click opens its menu. By pointer
/// alone, its name does the same for the keyboard.
pub(super) fn body(app: &mut SoundApp, ui: &Ui, track: TrackId, column: Rect) {
    let resp = ui.interact(column, ui.scope_id().with(("strip_body", track.0)), Sense::CLICK);
    if resp.clicked() {
        click(app, track, at_button(ui));
    }
    resp.context_menu(|ui| super::strip_menu(app, ui, track, resp.id));
}

/// What a press on `track`'s fader, drawn as `fader`, does to the selection.
pub(super) fn follow_click(app: &mut SoundApp, ui: &Ui, track: TrackId, fader: egui::Id) {
    let Some(resp) = ui.ctx().read_response(fader) else { return };
    let mods = at_button(ui);
    if resp.clicked() && (mods.command || mods.shift) && !mods.alt {
        click(app, track, mods);
    } else if (resp.clicked() || resp.drag_started()) && !contains(app, track) {
        click(app, track, Modifiers::NONE);
    }
    resp.context_menu(|ui| super::strip_menu(app, ui, track, resp.id));
    let hint = crate::localization::text("Ctrl-click: select several strips to work on them together");
    if !resp.dragged() {
        resp.on_hover_text(hint);
    }
}

/// A plain click on a switch of `lead`'s strip that is `on`: every strip selected with it takes the new state. False when
/// `lead` stands alone, and nothing is done.
pub(super) fn switch(app: &mut SoundApp, lead: TrackId, cmd: &str, on: bool, takes: impl Fn(&soundcraft_model::Track) -> bool) -> bool {
    let mut tracks = along_with(app, lead);
    if tracks.is_empty() {
        return false;
    }
    let session = app.engine.session();
    tracks.retain(|t| session.track(*t).is_some_and(&takes));
    tracks.push(lead);
    let ids: Vec<u64> = tracks.iter().map(|t| t.0).collect();
    // A refusal is on the status line already.
    let _ = app.run(cmd, json!({"tracks": ids, "value": !on}));
    true
}

/// The outline of a strip that works with others.
pub(super) fn outline(app: &SoundApp, ui: &Ui, track: TrackId, column: Rect) {
    if contains(app, track) {
        ui.painter().rect_stroke(column.shrink(0.5), 2.0, Stroke::new(2.0, Tokens::current().accent), StrokeKind::Inside);
    }
}

pub(super) fn highlight(ui: &Ui, r: Rect, fader: egui::Id) {
    let accent = Tokens::current().accent;
    let r = r.expand(1.5);
    ui.painter().rect_filled(r, 3.0, accent.gamma_multiply(0.18));
    ui.painter().rect_stroke(r, 3.0, Stroke::new(2.0, accent), StrokeKind::Inside);
    let _ = ui.ctx().accesskit_node_builder(fader, |node| node.set_selected(true));
}
