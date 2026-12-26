//! The offer to recover unsaved work an earlier run left in the autosave folder.

use crate::SoundApp;
use crate::theme::{Tokens, bold};
use egui::{Align2, vec2};

/// Offer the newest leftover autosave, one at a time.
pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    // Recovering loads the session's plugins again: first say which one was running at the crash.
    if !app.plugin_crash_notices.is_empty() {
        return;
    }
    let Some(left) = app.leftovers.first().cloned() else { return };
    let mut open = true;
    let mut recover = None;
    let mut window_open = true;
    let window = egui::Window::new(egui::RichText::new(crate::localization::text("Recover Unsaved Work")).font(bold(13.0)))
        .id(egui::Id::unique("Recover Unsaved Work"))
        .open(&mut window_open)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, -80.0));
    let closed = crate::os_dialog::show(ctx, window, "Recover Unsaved Work", true, crate::os_dialog::Size::Content, |ui| {
        let age = left.saved.elapsed().map_or_else(|_| crate::localization::text("recently").to_owned(), |d| ago(d.as_secs()));
        let what = crate::localization::text(if left.recording { "unsaved changes and an unfinished recording" } else { "unsaved changes" });
        ui.label(crate::localized_format!("“{name}” has {what} from an earlier run, autosaved {age}.", name = left.name, what = what, age = age));
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button(crate::localization::text("Discard")).clicked() {
                recover = Some(false);
            }
            let recover_button = egui::Button::new(egui::RichText::new(crate::localization::text("Recover")).strong()).fill(Tokens::current().accent);
            if ui
                .add_enabled(!app.engine.transport.recording, recover_button)
                .on_disabled_hover_text(crate::localization::text("Stop recording first"))
                .clicked()
            {
                recover = Some(true);
            }
        });
    });
    open &= window_open && !closed;
    if !open || recover.is_some() {
        app.leftovers.retain(|l| *l != left);
    }
    match recover {
        Some(true) => app.recover(&left),
        Some(false) => soundcraft_engine::autosave::discard(&left),
        None => {}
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
