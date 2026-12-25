//! File › Export › Selected Tracks as New AAF/OMF: the options of `file.export_aaf`, and then what
//! the export could not carry over.

use super::{Dialog, SoundApp, Value, json, unicode};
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
    pub(super) fn show(&mut self, app: &mut SoundApp, ui: &mut egui::Ui, enter: bool) -> Option<(String, Value)> {
        let web = cfg!(target_arch = "wasm32");
        ui.horizontal(|ui| {
            ui.label(crate::localization::text("File"));
            crate::widgets::named_text_field(
                ui.add(egui::TextEdit::singleline(&mut self.path).desired_width(420.0)),
                crate::localization::text("File"),
            );
            if let Some(pick) = &app.services.pick_save
                && ui.button(crate::localization::text("Browse…")).clicked()
                && let Some(p) = pick("file.export_aaf", std::path::Path::new(&self.path))
            {
                match unicode(&p) {
                    Ok(text) => self.path = text.to_owned(),
                    Err(e) => app.ui.status = crate::localization::error_text(&e.to_string()),
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label(crate::localization::text("Audio"));
            ui.add_enabled_ui(!web, |ui| ui.radio_value(&mut self.embedded, false, crate::localization::text("Separate WAV files")));
            ui.radio_value(&mut self.embedded, true, crate::localization::text("Inside the AAF file"));
        });
        egui::ComboBox::from_label(crate::localization::text("Bit Depth"))
            .selected_text(crate::localized_format!("{b}-bit", b = self.bit_depth))
            .show_ui(ui, |ui| {
                for b in [16, 24] {
                    ui.selectable_value(&mut self.bit_depth, b, crate::localized_format!("{b}-bit", b = b));
                }
            });
        let selected = app.engine.session().edit.selected_tracks.clone();
        // Still enabled while checked, so it can be cleared after the selection empties.
        ui.add_enabled_ui(!selected.is_empty() || self.selected_only, |ui| {
            crate::widgets::checkbox(ui, &mut self.selected_only, crate::localization::text("Selected tracks only"));
        });
        let nothing_selected = self.selected_only && selected.is_empty();
        if nothing_selected {
            ui.label(crate::localization::text("No tracks are selected."));
        }
        let dim = |text: &str| egui::RichText::new(crate::localization::text(text)).small().color(Tokens::current().text_dim);
        ui.label(dim(
            "Both modes use full recordings, even for short edits; time-stretched clips use only their edited part. Per channel, allow about 46 min at 48 kHz, 23 min at 96 kHz or 11 min at 192 kHz.",
        ));
        ui.label(dim("Mixer settings, plugins and automation are not exported. OMF export is not available yet."));
        // The button says what it will do: replacing is never the quiet default.
        let exists = !web && std::path::Path::new(&self.path).exists();
        if exists {
            ui.label(crate::localization::text("A file with this name already exists."));
        }
        // Windows cannot yet keep another export out while a file is swapped, so it only writes new files.
        let refused = exists && cfg!(windows);
        if refused {
            ui.label(crate::localization::text("Replacing an existing AAF is not available on Windows yet. Choose a new file name."));
        }
        if let Some(error) = &self.error {
            // It can name hundreds of tracks and recordings, so it scrolls and the buttons stay in the window.
            egui::ScrollArea::vertical().id_salt("aaf-export-error").max_height(120.0).show(ui, |ui| {
                // Announced when it appears: focus stays on the button that failed.
                let resp = ui.label(error);
                let _ = resp.ctx.accesskit_node_builder(resp.id, |node| node.set_live(egui::accesskit::Live::Assertive));
            });
        }
        let ready = !self.path.trim().is_empty() && !nothing_selected && !refused;
        // Enter exports to a new file only. Replacing takes a click, an assistive-technology click or a fresh Enter or
        // Space on a focused Replace: a held Enter's repeats, such as one carried over from the field, do not press it.
        super::dialog_buttons(ui, if exists { "Replace" } else { "Export" }, enter && !exists, ready, false, exists)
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
        ui.label(&self.summary);
        if !self.notes.is_empty() {
            ui.label(crate::localization::text("Not carried over, or only approximately:"));
            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                for note in &self.notes {
                    ui.label(format!("• {note}"));
                }
            });
        }
        ui.separator();
        // Nothing to cancel: the files are written.
        let ok = egui::Button::new(egui::RichText::new(crate::localization::text("OK")).strong()).fill(Tokens::current().accent);
        ui.add(ok).clicked() || enter
    }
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
