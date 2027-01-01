//! File › Export › Selected Tracks as New AAF/OMF: the options of `file.export_aaf`, and then what
//! the export could not carry over.

use super::{Dialog, SoundApp, Value, json, unicode};
use crate::controls::EditorUi as _;
use crate::theme::Tokens;

#[derive(Debug, Clone)]
pub struct AafExport {
    pub path: String,
    pub embedded: bool,
    pub bit_depth: u16,
    pub selected_only: bool,
    /// Why the last export failed; the form stays open with its choices.
    pub error: Option<String>,
}

impl AafExport {
    pub(super) fn new(e: &soundcraft_engine::Engine, home: &str) -> Self {
        let dir = e
            .path
            .as_deref()
            .and_then(|p| std::path::Path::new(p).parent())
            .filter(|d| !d.as_os_str().is_empty())
            .map_or_else(|| home.to_string(), |d| d.display().to_string());
        let session = e.session();
        Self {
            path: format!("{dir}/{}.aaf", soundcraft_engine::io::sanitize_name(&session.name)),
            embedded: cfg!(target_arch = "wasm32"),
            bit_depth: if session.bit_depth == soundcraft_model::BitDepthSetting::Int16 { 16 } else { 24 },
            selected_only: !session.edit.selected_tracks.is_empty(),
            error: None,
        }
    }

    fn params(&self, selected: &[soundcraft_model::TrackId], replace: bool) -> Value {
        let mut params = json!({
            "path": self.path,
            "audio": if self.embedded { "embedded" } else { "files" },
            "bit_depth": self.bit_depth,
            "replace": replace,
        });
        if self.selected_only {
            params["tracks"] = json!(selected.iter().map(|t| t.0).collect::<Vec<_>>());
        }
        params
    }

    /// The form; the command to run once it is confirmed.
    pub(super) fn show(&mut self, app: &mut SoundApp, ui: &mut egui::Ui, enter: bool, first_frame: bool) -> Option<(String, Value)> {
        let web = cfg!(target_arch = "wasm32");
        let mut enter = enter;
        ui.horizontal(|ui| {
            ui.caption(crate::localization::text("File"));
            let field = crate::widgets::named_text_field(
                ui.add(crate::controls::Input::new(&mut self.path).desired_width(420.0)),
                crate::localization::text("File"),
            );
            // Craft can route Enter to the field before the dialog sees it. Ignore the key that opened the dialog,
            // and leave Enter to any open popup (such as the field's own edit menu).
            enter |= !first_frame
                && !crate::framework::any_popup_open(ui.ctx())
                && field.has_focus()
                && crate::widgets::fresh_press(ui.ctx(), |key, mods| key == egui::Key::Enter && mods.is_none());
            if let Some(pick) = &app.services.pick_save
                && ui.action(crate::localization::text("Browse…")).clicked()
                && let Some(p) = pick("file.export_aaf", std::path::Path::new(&self.path))
            {
                match unicode(&p) {
                    Ok(text) => self.path = text.to_owned(),
                    Err(e) => app.ui.status = crate::localization::error_text(&e.to_string()),
                }
            }
        });
        ui.horizontal(|ui| {
            use craft_ui::choice::{Radio, RadioGroup};
            use craft_ui::contract::{Bind, Props as _, Show as _, ShowContainer as _};
            use craft_ui::layout_components::Row;
            ui.caption(crate::localization::text("Audio"));
            RadioGroup::new(crate::localization::text("Audio"), Bind::bound(&mut self.embedded)).show(ui, |ui, _| {
                Row::new().show(ui, |ui, _| {
                    Radio::new(false)
                        .label(crate::localization::text("Separate WAV files").to_owned())
                        .enabled(!web)
                        .size(craft_theme::ControlSize::Sm)
                        .show(ui);
                    Radio::new(true).label(crate::localization::text("Inside the AAF file").to_owned()).size(craft_theme::ControlSize::Sm).show(ui);
                });
            });
        });
        crate::controls::Picker::from_label(crate::localization::text("Bit Depth"))
            .selected_text(crate::localized_format!("{b}-bit", b = self.bit_depth))
            .show_ui(ui, |ui| {
                for b in [16, 24] {
                    ui.choose(&mut self.bit_depth, b, crate::localized_format!("{b}-bit", b = b));
                }
            });
        let selected = app.engine.session().edit.selected_tracks.clone();
        // Still enabled while checked, so it can be cleared after the selection empties.
        crate::widgets::checkbox_enabled(
            ui,
            !selected.is_empty() || self.selected_only,
            &mut self.selected_only,
            crate::localization::text("Selected tracks only"),
        );
        let nothing_selected = self.selected_only && selected.is_empty();
        if nothing_selected {
            ui.caption(crate::localization::text("No tracks are selected."));
        }
        let dim = |text: &str| egui::RichText::new(crate::localization::text(text)).small().color(Tokens::current().text_dim);
        ui.caption(dim(
            "Both modes use full recordings, even for short edits; time-stretched clips use only their edited part. Per channel, allow about 46 min at 48 kHz, 23 min at 96 kHz or 11 min at 192 kHz.",
        ));
        ui.caption(dim("Mixer settings, plugins and automation are not exported. OMF export is not available yet."));
        // The button says what it will do: replacing is never the quiet default.
        let exists = !web && std::path::Path::new(&self.path).exists();
        if exists {
            ui.caption(crate::localization::text("A file with this name already exists."));
        }
        // Windows cannot yet keep another export out while a file is swapped, so it only writes new files.
        let refused = exists && cfg!(windows);
        if refused {
            ui.caption(crate::localization::text("Replacing an existing AAF is not available on Windows yet. Choose a new file name."));
        }
        if let Some(error) = &self.error {
            // It can name hundreds of tracks and recordings, so it scrolls and the buttons stay in the window.
            egui::ScrollArea::vertical().id_salt("aaf-export-error").max_height(120.0).show(ui, |ui| {
                // Announced when it appears: focus stays on the button that failed.
                let resp = ui.add(crate::controls::report_text(error.as_str()));
                let _ = resp.ctx.accesskit_node_builder(resp.id, |node| node.set_live(egui::accesskit::Live::Assertive));
            });
        }
        let ready = !self.path.trim().is_empty() && !nothing_selected && !refused;
        // Enter exports to a new file only. Replacing takes a click, an assistive-technology click or a fresh Enter or
        // Space on a focused Replace: a held Enter's repeats, such as one carried over from the field, do not press it.
        super::dialog_buttons(ui, if exists { "Replace" } else { "Export" }, enter && !exists, ready, false, super::ConfirmKeys::Fresh)
            .then(|| ("file.export_aaf".to_string(), self.params(&selected, exists)))
    }
}

/// What an export did, from the command's reply.
#[derive(Debug, Clone)]
pub struct AafExported {
    pub summary: String,
    pub notes: Vec<String>,
}

impl AafExported {
    pub(super) fn new(reply: &Value) -> Self {
        let count = |key: &str| reply[key].as_u64().unwrap_or(0);
        Self {
            summary: crate::localized_format!(
                "Exported {} track(s), {} clip(s) and {} marker(s).",
                count("tracks"),
                count("clips"),
                count("markers")
            ),
            notes: reply["notes"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect(),
        }
    }

    /// True when the window should close.
    pub(super) fn show(&self, ui: &mut egui::Ui, enter: bool) -> bool {
        ui.set_max_width(460.0);
        ui.add(crate::controls::report_text(&self.summary));
        if !self.notes.is_empty() {
            ui.caption(crate::localization::text("Not carried over, or only approximately:"));
            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                for note in &self.notes {
                    ui.add(crate::controls::report_text(format!("• {}", note_text(note))));
                }
            });
        }
        ui.rule();
        // Nothing to cancel: the files are written.
        ui.add(crate::widgets::primary_button(crate::localization::text("OK"))).clicked() || enter
    }
}

/// An export's note for display: the reason translated, the names after it as they are.
fn note_text(note: &str) -> String {
    let text = crate::localization::text;
    if let Some((folder, rest)) = note.strip_prefix('“').and_then(|note| note.rsplit_once("” ")) {
        return text(&format!("“{{folder}}” {rest}")).replace("{folder}", folder);
    }
    const UNSYNCED: &str = "AAF written, but its directory could not be synced. A power failure could lose the export ({error}).";
    if let Some((before, after)) = UNSYNCED.split_once("{error}")
        && let Some(error) = note.strip_prefix(before).and_then(|note| note.strip_suffix(after))
    {
        return text(UNSYNCED).replace("{error}", error);
    }
    // A reason or a name may hold ": " itself: the reason is the first part the catalog has.
    let reasons = note.match_indices(": ").map(|(at, _)| note.split_at(at));
    for (reason, names) in reasons {
        let shown = text(reason);
        if shown != reason {
            return format!("{shown}{}", names_text(names));
        }
    }
    text(note).to_owned()
}

/// The names of a note, with the count of those it leaves out translated. The exporter counts only past
/// 50 names, so a shorter list that ends like a count ends with a name.
fn names_text(names: &str) -> String {
    const SHOWN: usize = 50;
    if names.matches(", ").count() + 1 >= SHOWN
        && let Some((listed, more)) = names.strip_suffix(" more").and_then(|names| names.rsplit_once(" and "))
        && !more.is_empty()
        && more.bytes().all(|b| b.is_ascii_digit())
    {
        return crate::localization::text("{names} and {n} more").replace("{n}", more).replace("{names}", listed);
    }
    names.to_owned()
}

/// Show the summary on success or leave the user's choices intact for a retry.
pub(super) fn finish(app: &mut SoundApp, dialog: &mut Dialog, result: Result<Value, String>) -> bool {
    match result {
        Ok(value) => {
            let done = AafExported::new(&value);
            app.ui.status = done.summary.clone();
            *dialog = Dialog::AafExported(done);
            true
        }
        Err(error) => {
            app.ui.status = crate::localization::error_text(&error);
            let Dialog::AafExport(form) = dialog else { return false };
            form.error = Some(app.ui.status.clone());
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::localization::{Language, enter};

    #[test]
    fn a_note_is_translated_and_its_names_are_kept() {
        let note = "Plugins were left out: Vocal: lead, Plugins were left out";
        assert_eq!(super::note_text(note), note);
        let _ru = enter(Language::Russian);
        assert_eq!(super::note_text(note), "Плагины не перенесены: Vocal: lead, Plugins were left out");
        assert_eq!(super::note_text("The session comments were left out"), "Комментарии сессии не перенесены");
        let moved = "Markers before the timeline start were moved to the start: Intro";
        assert_eq!(super::note_text(moved), "Маркеры до начала шкалы времени перенесены в её начало: Intro");
        let solo = "Solo was left out: these tracks are silent here and heard in the AAF: Bass: DI";
        assert_eq!(super::note_text(solo), "Соло не перенесено: эти дорожки здесь не звучат, а в AAF слышны: Bass: DI");
        let unsynced = "AAF written, but its directory could not be synced. A power failure could lose the export (Input/output error (os error 5)).";
        assert_eq!(
            super::note_text(unsynced),
            "Файл AAF записан, но его папку не удалось синхронизировать с диском. При сбое питания экспорт может пропасть (Input/output error (os error 5))."
        );
        let many = vec!["Take"; 50].join(", ");
        assert_eq!(super::note_text(&format!("Plugins were left out: {many} and 7 more")), format!("Плагины не перенесены: {many} и ещё 7"));
        assert_eq!(super::note_text("Plugins were left out: Bass and 7 more"), "Плагины не перенесены: Bass and 7 more");
        let note = "“My ” takes” keeps its own permissions, which let fewer people in than the AAF does";
        assert!(super::note_text(note).starts_with("«My ” takes» сохраняет"), "{}", super::note_text(note));
    }
}
