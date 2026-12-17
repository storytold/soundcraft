//! The offer to recover unsaved work an earlier run left in the autosave folder.

use crate::SoundApp;
use crate::theme::{Tokens, bold};
use egui::{Align2, vec2};

/// Offer the newest leftover autosave, one at a time.
pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let Some(left) = app.leftovers.first().cloned() else { return };
    let mut open = true;
    let mut recover = None;
    let mut open_later = false;
    let mut selected = &left;
    let confirm = egui::Id::unique(("discard recovery", &left.dir));
    let mut deleting = ctx.data_mut(|d| d.get_temp::<bool>(confirm).unwrap_or_default());
    egui::Window::new(egui::RichText::new(crate::localization::text("Recover Unsaved Work")).font(bold(13.0)))
        .id(egui::Id::unique("Recover Unsaved Work"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, -80.0))
        .show(ctx, |ui| {
            let age = left.saved.elapsed().map_or_else(|_| crate::localization::text("recently").to_owned(), |d| ago(d.as_secs()));
            let what = crate::localization::text(if left.recording { "unsaved changes and an unfinished recording" } else { "unsaved changes" });
            ui.label(crate::localized_format!("“{name}” has {what} from an earlier run, autosaved {age}.", name = left.name, what = what, age = age));
            if left.is_copy() {
                ui.label(crate::localization::text("Recovery will open a copy to protect the original."));
            }
            if !left.earlier().is_empty() {
                ui.label(crate::localized_format!("Latest usable version {n}", n = left.number()));
                ui.collapsing(crate::localization::text("Earlier versions"), |ui| {
                    ui.label(crate::localization::text("Earlier versions open as copies."));
                    for version in left.earlier() {
                        let seconds = version.saved.elapsed().unwrap_or_default().as_secs();
                        let label = crate::localized_format!("Open version {n} · {seconds} seconds ago", n = version.number(), seconds = seconds);
                        if ui.add_enabled(!app.engine.transport.recording, egui::Button::new(label)).clicked() {
                            selected = version;
                            recover = Some(true);
                        }
                    }
                });
            }
            ui.separator();
            ui.horizontal(|ui| {
                if deleting {
                    if ui.button(crate::localization::text("Delete all recovery versions")).clicked() {
                        recover = Some(false);
                    }
                    if ui.button(crate::localization::text("Cancel")).clicked() {
                        deleting = false;
                    }
                } else if ui.button(crate::localization::text("Discard")).clicked() {
                    deleting = true;
                }
                if ui.button(crate::localization::text("Later")).clicked() {
                    open_later = true;
                }
                let recover_button =
                    egui::Button::new(egui::RichText::new(crate::localization::text("Recover")).strong()).fill(Tokens::current().accent);
                if ui
                    .add_enabled(!app.engine.transport.recording, recover_button)
                    .on_disabled_hover_text(crate::localization::text("Stop recording first"))
                    .clicked()
                {
                    recover = Some(true);
                }
            });
        });
    let mut dismiss = !open || open_later || ctx.input(|i| i.key_pressed(egui::Key::Escape));
    match recover {
        Some(true) => {
            let epoch = app.doc_epoch;
            app.recover(selected);
            dismiss = app.doc_epoch != epoch;
            app.ui.announcement.clone_from(&app.ui.status);
            app.ui.announcements += 1;
        }
        Some(false) => match soundcraft_engine::autosave::discard(&left) {
            Ok(()) => dismiss = true,
            Err(err) => {
                dismiss = false;
                app.ui.status = crate::localized_format!("Could not delete recovery versions. {err}", err = err);
                app.ui.announcement.clone_from(&app.ui.status);
                app.ui.announcements += 1;
            }
        },
        None => {}
    }
    ctx.data_mut(|d| d.insert_temp(confirm, deleting && !dismiss));
    if dismiss {
        app.leftovers.retain(|l| *l != left);
    }
}

fn ago(secs: u64) -> String {
    let (n, unit) = match secs {
        0..60 => return crate::localization::text("less than a minute ago").to_owned(),
        60..3_600 => (secs / 60, "minute"),
        3_600..86_400 => (secs / 3_600, "hour"),
        _ => (secs / 86_400, "day"),
    };
    let unit = crate::localization::text(unit);
    if n == 1 {
        crate::localized_format!("{n} {unit} ago", n = n, unit = unit)
    } else {
        crate::localized_format!("{n} {unit}s ago", n = n, unit = unit)
    }
}
