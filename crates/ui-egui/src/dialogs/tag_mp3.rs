//! File › Tag MP3...: the form for `file.tag_mp3`, which sets the tag of an MP3 already on disk. A field left empty keeps
//! what the file has; the command itself also takes the rarer fields and clears them.

use super::{Dialog, SoundApp, buttons_enabled, unicode};
use crate::localization::text;
use serde_json::{Value, json};

pub(super) const CMD: &str = "file.tag_mp3";
/// What the file chooser is asked for when it picks the cover.
pub const PICK_COVER: &str = "file.tag_mp3.cover";

/// What the form holds.
#[derive(Debug, Clone, Default)]
pub struct TagMp3 {
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub cover: String,
    /// Chapters from the session's markers.
    pub chapters: bool,
    /// The file starts where the edit selection does, as a bounce of a selection does, not at the start of the session.
    pub from_selection: bool,
    /// The first field has taken the keyboard focus.
    focused: bool,
}

impl TagMp3 {
    pub(super) fn dialog() -> Dialog {
        Dialog::TagMp3(Box::default())
    }

    /// The command's parameters; `None` while there is no file or nothing to change.
    fn params(&self, selection_start: Option<i64>, markers: bool) -> Option<Value> {
        let path = self.path.trim();
        let mut p = json!({});
        for (key, value) in [("title", &self.title), ("artist", &self.artist), ("album", &self.album), ("cover", &self.cover)] {
            if !value.trim().is_empty() {
                p[key] = json!(value.trim());
            }
        }
        if self.chapters && markers {
            p["chapters"] = json!("markers");
            if let Some(start) = selection_start.filter(|_| self.from_selection) {
                p["offset"] = json!(start);
            }
        }
        if path.is_empty() || p.as_object().is_none_or(serde_json::Map::is_empty) {
            return None;
        }
        p["path"] = json!(path);
        Some(p)
    }

    /// Draws the form; the parameters once it is confirmed.
    pub(super) fn show(&mut self, app: &mut SoundApp, ui: &mut egui::Ui, enter: bool) -> Option<Value> {
        egui::Grid::new("tag_mp3").num_columns(3).show(ui, |ui| {
            let file = field(ui, "MP3 file", &mut self.path);
            // Not in a pass with an Enter in its input: a field gives the focus up on Enter, and it can be the one that opened the dialog.
            if !self.focused && !ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                file.request_focus();
                self.focused = true;
            }
            browse(app, ui, "Browse for the MP3 file", CMD, &mut self.path);
            ui.end_row();
            for (label, value) in [("Title", &mut self.title), ("Artist", &mut self.artist), ("Album", &mut self.album)] {
                field(ui, label, value);
                ui.end_row();
            }
            field(ui, "Cover image", &mut self.cover);
            browse(app, ui, "Browse for the cover image", PICK_COVER, &mut self.cover);
            ui.end_row();
        });
        let s = app.engine.session();
        // With no marker to write, the command would take the file's own chapters out.
        let markers = s.markers.iter().any(|m| m.kind != soundcraft_model::MarkerKind::None);
        let selection = Some(s.edit.selection).filter(|r| r.end > r.start).map(|r| r.start);
        crate::widgets::checkbox_enabled(ui, markers, &mut self.chapters, text("Chapters from the session's markers"));
        crate::widgets::checkbox_enabled(
            ui,
            markers && self.chapters && selection.is_some(),
            &mut self.from_selection,
            text("The file starts at the edit selection"),
        );
        ui.label(
            egui::RichText::new(text("Changes the file itself. A field left empty keeps what the file has."))
                .small()
                .color(crate::theme::Tokens::current().text_dim),
        );
        let params = self.params(selection, markers);
        if buttons_enabled(ui, "Tag", enter, params.is_some()) { params } else { None }
    }
}

/// A labelled text field. Enter doesn't take the keyboard focus out of it: the dialog stays open when the form isn't
/// ready or the command refuses it.
fn field(ui: &mut egui::Ui, label: &str, value: &mut String) -> egui::Response {
    ui.label(text(label));
    // Sized here: a grid cell offers a field only the width its column had before.
    let size = egui::vec2(360.0, ui.spacing().interact_size.y);
    let field = crate::widgets::named_text_field(ui.add_sized(size, egui::TextEdit::singleline(value)), text(label));
    if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        field.request_focus();
    }
    field
}

/// A Browse button, `name` to a screen reader, that puts the file picked for `purpose` in `path`.
fn browse(app: &mut SoundApp, ui: &mut egui::Ui, name: &str, purpose: &str, path: &mut String) {
    let Some(pick) = &app.services.pick_open else { return };
    let button = ui.button(text("Browse…"));
    let _ = button.ctx.accesskit_node_builder(button.id, |node| node.set_description(text(name)));
    if button.clicked()
        && let Some(picked) = pick(purpose, &[])
    {
        match unicode(&picked) {
            Ok(picked) => *path = picked.to_owned(),
            Err(e) => app.ui.status = crate::localization::error_text(&e.to_string()),
        }
    }
}
