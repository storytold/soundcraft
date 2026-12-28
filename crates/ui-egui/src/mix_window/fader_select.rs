//! Faders selected in the mixer to move together: Ctrl-click (Command on a Mac) on a fader adds it or takes it out, and a
//! drag on one of them moves them all, each keeping its distance to the others. A click or drag on a fader that isn't
//! selected, or a click on a strip's name, lets them go. It is apart from the selection of tracks.

use crate::SoundApp;
use crate::theme::Tokens;
use egui::{Rect, Stroke, StrokeKind, Ui};
use soundcraft_model::TrackId;

#[derive(Debug, Default)]
pub(crate) struct FaderSelection {
    /// The session they are in.
    session: u64,
    tracks: Vec<TrackId>,
}

impl FaderSelection {
    pub(crate) fn contains(&self, session: u64, track: TrackId) -> bool {
        self.session == session && self.tracks.contains(&track)
    }

    /// The other faders that move with `lead`'s: none unless it is selected itself.
    pub(crate) fn along_with(&self, session: u64, lead: TrackId) -> Vec<TrackId> {
        if !self.contains(session, lead) {
            return Vec::new();
        }
        self.tracks.iter().copied().filter(|t| *t != lead).collect()
    }

    pub(crate) fn clear(&mut self) {
        self.tracks.clear();
    }

    fn toggle(&mut self, session: u64, track: TrackId) {
        if self.session != session {
            (self.session, self.tracks) = (session, Vec::new());
        }
        if let Some(at) = self.tracks.iter().position(|t| *t == track) {
            self.tracks.remove(at);
        } else {
            self.tracks.push(track);
        }
    }
}

/// What a press on `track`'s fader, drawn as `fader`, does to the selection.
pub(super) fn follow_click(app: &mut SoundApp, ui: &Ui, track: TrackId, fader: egui::Id) {
    let Some(resp) = ui.ctx().read_response(fader) else { return };
    // As the button had it: on a slow frame the key may be up already.
    let mods = ui.input(|i| {
        let at_button = i.events.iter().rev().find_map(|e| match e {
            egui::Event::PointerButton { button: egui::PointerButton::Primary, modifiers, .. } => Some(*modifiers),
            _ => None,
        });
        at_button.unwrap_or(i.modifiers)
    });
    let session = app.engine.session_serial();
    if resp.clicked() && (mods.command || mods.ctrl) && !mods.alt {
        app.fader_selection.toggle(session, track);
    } else if (resp.clicked() || resp.drag_started()) && !app.fader_selection.contains(session, track) {
        app.fader_selection.clear();
    }
    let hint = crate::localization::text("Ctrl-click: select several faders to move them together");
    if !resp.dragged() {
        resp.on_hover_text(hint);
    }
}

pub(super) fn highlight(ui: &Ui, r: Rect, fader: egui::Id) {
    let accent = Tokens::current().accent;
    let r = r.expand(1.5);
    ui.painter().rect_filled(r, 3.0, accent.gamma_multiply(0.18));
    ui.painter().rect_stroke(r, 3.0, Stroke::new(2.0, accent), StrokeKind::Inside);
    let _ = ui.ctx().accesskit_node_builder(fader, |node| node.set_selected(true));
}
