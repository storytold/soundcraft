//! File › Export › Selected Tracks as New AAF/OMF: the options of `file.export_aaf` and
//! `file.export_omf`, and then what the export could not carry over.

use super::{SoundApp, Value, json, unicode};
use crate::theme::Tokens;

#[derive(Debug, Clone)]
pub struct AafExport {
    pub path: String,
    /// OMF 2.0 instead of AAF.
    pub omf: bool,
    pub embedded: bool,
    pub bit_depth: u16,
    pub selected_only: bool,
    /// Why the last export failed; the form stays open with its choices.
    pub error: Option<String>,
}

impl AafExport {
    pub(super) fn new(e: &soundcraft_engine::Engine, home: &str, omf: bool) -> Self {
        let dir = e
            .path
            .as_deref()
            .and_then(|p| std::path::Path::new(p).parent())
            .filter(|d| !d.as_os_str().is_empty())
            .map_or_else(|| home.to_string(), |d| d.display().to_string());
        let session = e.session();
        Self {
            path: format!("{dir}/{}.{}", soundcraft_engine::io::sanitize_name(&session.name), if omf { "omf" } else { "aaf" }),
            omf,
            embedded: cfg!(target_arch = "wasm32"),
            bit_depth: if session.bit_depth == soundcraft_model::BitDepthSetting::Int16 { 16 } else { 24 },
            selected_only: !session.edit.selected_tracks.is_empty(),
            error: None,
        }
    }

    fn command(&self) -> &'static str {
        if self.omf { "file.export_omf" } else { "file.export_aaf" }
    }

    /// Give the path the chosen format's extension, when it has the other one.
    fn match_extension(&mut self) {
        let (from, to) = if self.omf { (".aaf", ".omf") } else { (".omf", ".aaf") };
        if self.path.to_ascii_lowercase().ends_with(from) {
            self.path.truncate(self.path.len() - from.len());
            self.path.push_str(to);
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
            ui.label(crate::localization::text("Format"));
            let aaf = ui.radio_value(&mut self.omf, false, "AAF");
            let omf = ui.radio_value(&mut self.omf, true, "OMF");
            if aaf.changed() || omf.changed() {
                self.match_extension();
            }
        });
        ui.horizontal(|ui| {
            ui.label(crate::localization::text("File"));
            crate::widgets::named_text_field(
                ui.add(egui::TextEdit::singleline(&mut self.path).desired_width(420.0)),
                crate::localization::text("File"),
            );
            if let Some(pick) = &app.services.pick_save
                && ui.button(crate::localization::text("Browse…")).clicked()
                && let Some(p) = pick(self.command(), std::path::Path::new(&self.path))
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
            let inside = if self.omf { crate::localization::text("Inside the OMF file") } else { crate::localization::text("Inside the AAF file") };
            ui.radio_value(&mut self.embedded, true, inside);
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
        ui.label(dim("Mixer settings, plugins and automation are not exported. OMF files hold no markers."));
        // The button says what it will do: replacing is never the quiet default.
        let exists = !web && std::path::Path::new(&self.path).exists();
        if exists {
            ui.label(crate::localization::text("A file with this name already exists."));
        }
        if let Some(error) = &self.error {
            // Announced when it appears: focus stays on the button that failed.
            let resp = ui.label(error);
            let _ = resp.ctx.accesskit_node_builder(resp.id, |node| node.set_live(egui::accesskit::Live::Assertive));
        }
        let ready = !self.path.trim().is_empty() && !nothing_selected;
        // Enter exports to a new file only; replacing takes a click on Replace.
        super::buttons_enabled(ui, if exists { "Replace" } else { "Export" }, enter && !exists, ready)
            .then(|| (self.command().to_string(), self.params(&selected, exists)))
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
