//! The offer to recover unsaved work an earlier run left in the autosave folder.

use crate::SoundApp;
use crate::theme::{Tokens, bold};
use egui::{Align2, vec2};

/// How long the buttons wait when another session comes up, in seconds.
const SETTLE: f64 = 0.5;

/// Offer the newest leftover autosave, one at a time. One that another SoundCraft recovered or
/// discarded since the launch is no longer offered.
pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    while app.leftovers.first().is_some_and(|l| l.gone()) {
        app.leftovers.remove(0);
    }
    let Some(left) = app.leftovers.first().cloned() else { return };
    // A click meant for the work shown before must not land on this one, so its buttons wait a moment.
    let (key, now) = (egui::Id::unique("Recovery offer"), ctx.input(|i| i.time));
    let shown = ctx.data(|d| d.get_temp(key)).filter(|(dir, _): &(std::path::PathBuf, f64)| *dir == left.dir);
    let since = shown.map_or(now, |(_, since)| since);
    ctx.data_mut(|d| d.insert_temp(key, (left.dir.clone(), since)));
    let ready = now - since >= SETTLE;
    ctx.request_repaint_after(std::time::Duration::from_secs_f64(if ready { 1.0 } else { SETTLE }));
    let mut open = true;
    let mut recover = None;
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
            ui.separator();
            ui.horizontal(|ui| {
                if ui.add_enabled(ready, egui::Button::new(crate::localization::text("Discard"))).clicked() {
                    recover = Some(false);
                }
                let recover_button =
                    egui::Button::new(egui::RichText::new(crate::localization::text("Recover")).strong()).fill(Tokens::current().accent);
                let recording = app.engine.transport.recording;
                let mut button = ui.add_enabled(ready && !recording, recover_button);
                if recording {
                    button = button.on_disabled_hover_text(crate::localization::text("Stop recording first"));
                }
                if button.clicked() {
                    recover = Some(true);
                }
            });
        });
    let Some(recover) = recover else {
        if !open {
            app.leftovers.retain(|l| *l != left);
        }
        return;
    };
    match soundcraft_engine::autosave::claim(&left) {
        Ok(claim) => {
            app.leftovers.retain(|l| *l != left);
            if recover {
                let _ = app.recover_claimed(&left, claim, false);
            } else if !claim.discard() {
                app.ui.status = crate::localized_format!("Couldn't delete all of “{name}”.", name = left.name);
            }
        }
        // Another SoundCraft was faster: the next frame offers what is left.
        Err(_) if left.gone() => {}
        // It is still offered, as the other SoundCraft may crash before it has recovered it.
        Err(_) => {
            app.ui.say(crate::localized_format!("Another SoundCraft is using “{name}” right now.", name = left.name));
        }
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
