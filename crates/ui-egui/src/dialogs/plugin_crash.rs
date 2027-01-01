//! Says which plugin an earlier run was inside when it ended unexpectedly.

use crate::SoundApp;
use crate::controls::EditorUi as _;
use crate::theme::{Tokens, bold};
use egui::{Align2, vec2};
use serde_json::json;
use soundcraft_dsp::plugin_activity::{self, Action, Note};

/// Show the notices of the last crash, one at a time, then open the files that waited for them.
/// `esc_taken` when a dialog, Preferences or Search was open in this pass: an Esc then closes that one.
pub fn show(app: &mut SoundApp, ctx: &egui::Context, esc_taken: bool) {
    let Some(note) = app.plugin_crash_notices.first().cloned() else {
        open_waiting(app);
        return;
    };
    let mut open = true;
    // Taken, so the question a waiting session may ask in this pass doesn't get the same Escape.
    let mut seen = !esc_taken && crate::framework::take_escape(ctx);
    let mut load_again = false;
    egui::Window::new(egui::RichText::new(crate::localization::text("SoundCraft Closed Unexpectedly")).font(bold(13.0)))
        .id(egui::Id::unique("SoundCraft Closed Unexpectedly"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(420.0)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, -80.0))
        .show(ctx, |ui| {
            ui.label(what_happened(&note));
            let held = plugin_activity::is_held(&note.format, &note.plugin);
            ui.label(crate::localization::text(if held {
                "The plugin may be the cause, so it is switched off until you restart SoundCraft. Its settings in your sessions are kept."
            } else {
                "The plugin may be the cause. If it happens again, check for an update to the plugin."
            }));
            ui.rule();
            let ok = ui
                .horizontal(|ui| {
                    if !held {
                        return ui.button(crate::localization::text("OK"));
                    }
                    let t = Tokens::current();
                    let keep = egui::RichText::new(crate::localization::text("Keep It Off")).color(t.text_on(t.accent_dark));
                    let ok = ui.add(egui::Button::new(keep).fill(t.accent_dark));
                    let load = egui::Button::new(crate::localization::text("Load It Anyway")).stroke(egui::Stroke::new(1.0, t.text_dim));
                    load_again = ui.add(load).clicked();
                    ok
                })
                .inner;
            // Once per notice, so the keyboard and a screen reader land on it and can leave again.
            let left = app.plugin_crash_notices.len();
            if ui.data_mut(|d| std::mem::replace(d.get_temp_mut_or_default::<usize>(ok.id), left)) != left {
                ok.request_focus();
            }
            seen |= ok.clicked();
        });
    if load_again {
        if let Err(e) = app.run("plugins.load_again", json!({"plugin": note.plugin, "format": note.format})) {
            app.ui.status = crate::localization::error_text(&e);
        }
        seen = true;
    }
    if !open || seen {
        app.plugin_crash_notices.retain(|n| *n != note);
        if app.plugin_crash_notices.is_empty() {
            open_waiting(app);
        }
    }
}

/// Opens the files that waited for the notices. A session being opened or asked about was chosen after them: they wait for
/// it too, and are dropped if it opens (`SoundApp::document_replaced`).
fn open_waiting(app: &mut SoundApp) {
    if app.open_after_crash_notice.is_empty() || app.opening.pending() || crate::opening::asking(app) {
        return;
    }
    let files = std::mem::take(&mut app.open_after_crash_notice);
    // Each is opened as it was given, whoever closed the notice.
    soundcraft_engine::file_access::unconfined(|| {
        for (path, roots) in files {
            soundcraft_engine::file_access::confine(roots.as_ref(), || super::open_path(app, &path));
        }
    });
}

/// Whole sentences, so each can be translated as one.
fn what_happened(Note { plugin, format, action }: &Note) -> String {
    match action {
        Action::Load => {
            crate::localized_format!("SoundCraft closed unexpectedly while loading “{plugin}” ({format}).", plugin = plugin, format = format)
        }
        Action::SetUp => {
            crate::localized_format!("SoundCraft closed unexpectedly while starting “{plugin}” ({format}).", plugin = plugin, format = format)
        }
        Action::RestoreState => crate::localized_format!(
            "SoundCraft closed unexpectedly while restoring the settings of “{plugin}” ({format}).",
            plugin = plugin,
            format = format
        ),
        Action::SaveState => crate::localized_format!(
            "SoundCraft closed unexpectedly while reading the settings of “{plugin}” ({format}).",
            plugin = plugin,
            format = format
        ),
        Action::OpenWindow => crate::localized_format!(
            "SoundCraft closed unexpectedly while opening the window of “{plugin}” ({format}).",
            plugin = plugin,
            format = format
        ),
        Action::CloseWindow => crate::localized_format!(
            "SoundCraft closed unexpectedly while closing the window of “{plugin}” ({format}).",
            plugin = plugin,
            format = format
        ),
        Action::Callback => crate::localized_format!(
            "SoundCraft closed unexpectedly while “{plugin}” ({format}) was working in the background.",
            plugin = plugin,
            format = format
        ),
    }
}
