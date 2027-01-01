//! Says which plugin an earlier run was inside when it ended unexpectedly, or, when it ended during playback and
//! nobody knows which one it was, offers to go on with every installed plugin switched off.

use crate::SoundApp;
use crate::controls::EditorUi as _;
use crate::theme::{Tokens, bold};
use egui::{Align2, vec2};
use serde_json::json;
use soundcraft_dsp::plugin_activity::{self, Action, Note};

/// Whether a notice is still up. What may load the same plugin again waits for it.
pub(crate) fn asking(app: &SoundApp) -> bool {
    !app.plugin_crash_notices.is_empty() || app.playback_crash.is_some()
}

/// Show the notices of the last crash, one at a time, then open the files that waited for them.
/// `esc_taken` when a dialog, Preferences or Search was open in this pass: an Esc then closes that one.
pub fn show(app: &mut SoundApp, ctx: &egui::Context, esc_taken: bool) {
    let Some(note) = app.plugin_crash_notices.first().cloned() else {
        during_playback(app, ctx, esc_taken);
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
        open_waiting(app);
    }
}

/// The question after a crash during playback. The plugins are off until it is answered, so leaving it any other way
/// than with Open as Usual keeps them off.
fn during_playback(app: &mut SoundApp, ctx: &egui::Context, esc_taken: bool) {
    let Some(session) = app.playback_crash.clone() else { return };
    let mut open = true;
    let mut keep_off = !esc_taken && crate::framework::take_escape(ctx);
    let mut as_usual = false;
    egui::Window::new(egui::RichText::new(crate::localization::text("SoundCraft Closed Unexpectedly")).font(bold(13.0)))
        .id(egui::Id::unique("SoundCraft Closed During Playback"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(440.0)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, -80.0))
        .show(ctx, |ui| {
            ui.label(crate::localized_format!(
                "SoundCraft closed unexpectedly while “{session}” was playing. One of your installed plugins may be the cause.",
                session = session
            ));
            ui.add_space(4.0);
            ui.label(crate::localization::text(
                "You can open the session with all installed plugins switched off. Their settings are kept, and SoundCraft’s own plugins stay on. To switch them back on, click Turn Plugins On at the top of the window.",
            ));
            ui.separator();
            ui.horizontal(|ui| {
                let t = Tokens::current();
                let text = egui::RichText::new(crate::localization::text("Open With Plugins Off")).color(t.text_on(t.accent_dark));
                let off = ui.add(egui::Button::new(text).fill(t.accent_dark));
                let usual = egui::Button::new(crate::localization::text("Open as Usual")).stroke(egui::Stroke::new(1.0, t.text_dim));
                as_usual = ui.add(usual).clicked();
                // Once, so the keyboard and a screen reader land on it and can leave again.
                if !ui.data_mut(|d| std::mem::replace(d.get_temp_mut_or_default::<bool>(off.id), true)) {
                    off.request_focus();
                }
                keep_off |= off.clicked();
            });
        });
    if as_usual {
        turn_all_on(app);
    }
    if !open || keep_off || as_usual {
        app.playback_crash = None;
    }
}

fn turn_all_on(app: &mut SoundApp) {
    if let Err(e) = app.run("plugins.load_again", json!({})) {
        app.ui.status = crate::localization::error_text(&e);
    }
}

/// While every installed plugin is switched off, says so along the top of the window and turns them back on.
pub fn strip(app: &mut SoundApp, ui: &mut egui::Ui) {
    if asking(app) || !plugin_activity::all_held() {
        return;
    }
    let t = Tokens::current();
    let on = t.text_on(t.accent_dark);
    let frame = egui::Frame::NONE.fill(t.accent_dark).inner_margin(egui::Margin::symmetric(12, 0));
    let mut turn_on = false;
    egui::Panel::top("installed_plugins_off").exact_size(30.0).frame(frame).show(ui, |ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let text = egui::RichText::new(crate::localization::text("Turn Plugins On")).font(bold(13.0)).color(t.accent_dark);
            turn_on = ui.add(egui::Button::new(text).fill(on)).clicked();
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.label(egui::RichText::new(crate::localization::text("Installed plugins are off")).font(bold(13.0)).color(on));
                let why = crate::localization::text("SoundCraft closed unexpectedly during playback. Their settings are kept.");
                ui.add(egui::Label::new(egui::RichText::new(why).color(on)).truncate());
            });
        });
    });
    if turn_on {
        turn_all_on(app);
    }
}

/// Opens the files that waited for the notices. A session being opened or asked about was chosen after them: they wait for
/// it too, and are dropped if it opens (`SoundApp::document_replaced`).
fn open_waiting(app: &mut SoundApp) {
    if app.open_after_crash_notice.is_empty() || asking(app) || app.opening.pending() || crate::opening::asking(app) {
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
