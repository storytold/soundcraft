//! File › Export › Selected Tracks as New AAF/OMF: the choices, and the export, which runs beside the window.

use crate::SoundApp;
use crate::localization::{error_text, text};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::mpsc;

pub(crate) struct AafExport {
    pub(crate) open: bool,
    omf: bool,
    files: bool,
    handles: f64,
    busy: Option<mpsc::Receiver<Result<Value, String>>>,
}

impl Default for AafExport {
    fn default() -> Self {
        AafExport { open: false, omf: false, files: false, handles: 2.0, busy: None }
    }
}

/// The path offered first: named after the session, beside it.
fn proposed(app: &SoundApp, omf: bool) -> PathBuf {
    let folder = app.engine.path.as_deref().and_then(|p| std::path::Path::new(p).parent()).map(PathBuf::from);
    let name = soundcraft_engine::io::sanitize_name(&app.engine.session().name);
    folder.unwrap_or_else(|| PathBuf::from(crate::dialogs::default_dir())).join(format!("{name}.{}", if omf { "omf" } else { "aaf" }))
}

/// Exports the selected tracks to `path` with the choices of the window.
fn start(app: &mut SoundApp, picked: PathBuf, ctx: &egui::Context) {
    let path = picked.with_extension(if app.aaf_export.omf { "omf" } else { "aaf" });
    // The save dialog asked about the file it returned, and about no other.
    let replace = app.services.pick_save.is_some() && path == picked && path.is_file();
    let s = app.engine.session();
    let tracks: Vec<u64> = s.edit.selected_tracks.iter().map(|t| t.0).collect();
    let params = json!({"path": path, "tracks": tracks, "audio": if app.aaf_export.files { "files" } else { "embedded" },
        "handles": app.aaf_export.handles, "replace": replace});
    let mut copy = app.export_engine();
    let roots = soundcraft_engine::file_access::current();
    let (tx, rx) = mpsc::channel();
    app.aaf_export.busy = Some(rx);
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let run = || copy.execute("file.export_aaf", &params).map_err(|e| e.to_string());
        let _ = tx.send(soundcraft_engine::file_access::confine(roots.as_ref(), run));
        ctx.request_repaint();
    });
}

fn finish(app: &mut SoundApp) {
    let Some(rx) = &app.aaf_export.busy else { return };
    let result = match rx.try_recv() {
        Ok(result) => result,
        Err(mpsc::TryRecvError::Empty) => return,
        Err(mpsc::TryRecvError::Disconnected) => Err("the export stopped".into()),
    };
    app.aaf_export.busy = None;
    let said = match result {
        Ok(done) => {
            app.aaf_export.open = false;
            let name = std::path::Path::new(done["path"].as_str().unwrap_or_default()).file_name().unwrap_or_default().to_string_lossy().into_owned();
            let made = crate::localized_format!(
                "Exported {name}: {n} mono tracks, {clips} clips",
                name = name,
                n = done["tracks"].as_u64().unwrap_or(0),
                clips = done["clips"].as_u64().unwrap_or(0)
            );
            let warned = done["warnings"].as_array().into_iter().flatten().filter_map(Value::as_str).map(error_text);
            std::iter::once(made).chain(warned).collect::<Vec<_>>().join(" · ")
        }
        Err(why) => error_text(&why),
    };
    app.ui.say(said);
}

pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    finish(app);
    if !app.aaf_export.open {
        return;
    }
    let mut open = true;
    let mut go = false;
    let s = app.engine.session();
    let audio = s.tracks.iter().filter(|t| t.kind == soundcraft_model::TrackKind::Audio && s.edit.selected_tracks.contains(&t.id)).count();
    let shown = crate::window_style::window(text("Export AAF/OMF"))
        .id(egui::Id::unique("Export AAF/OMF"))
        .default_pos(ctx.content_rect().center() - egui::vec2(190.0, 140.0))
        .open(&mut open)
        .resizable(false)
        .show(ctx, |ui| {
            ui.set_width(380.0);
            ui.label(crate::localized_format!("{n} selected audio tracks", n = audio));
            ui.label(text("Clips, clip gain, fades and markers are exported. Volume, pan, inserts and sends stay in the session."));
            let x = &mut app.aaf_export;
            ui.add_enabled_ui(x.busy.is_none(), |ui| {
                egui::Grid::new("aaf_export").num_columns(2).show(ui, |ui| {
                    ui.label(text("Format"));
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut x.omf, false, "AAF");
                        ui.radio_value(&mut x.omf, true, "OMF");
                    });
                    ui.end_row();
                    ui.label(text("Audio"));
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut x.files, false, text("In the file"));
                        ui.radio_value(&mut x.files, true, text("Separate files"));
                    });
                    ui.end_row();
                    let label = ui.label(text("Handles"));
                    ui.add(egui::DragValue::new(&mut x.handles).range(0.0..=600.0).speed(0.1).suffix(" s").max_decimals(1)).labelled_by(label.id);
                    ui.end_row();
                });
                ui.horizontal(|ui| {
                    go = ui.add_enabled(audio > 0, egui::Button::new(text("Export…"))).clicked();
                    if x.busy.is_some() {
                        ui.spinner();
                        ui.label(text("Exporting"));
                    }
                });
            });
        });
    crate::panels::escape_window(ctx, &shown, &mut open);
    app.aaf_export.open = open;
    if go {
        let first = proposed(app, app.aaf_export.omf);
        match &app.services.pick_save {
            Some(pick) => {
                if let Some(path) = pick("file.export_aaf", &first) {
                    start(app, path, ctx);
                }
            }
            None => start(app, first, ctx),
        }
    }
}
