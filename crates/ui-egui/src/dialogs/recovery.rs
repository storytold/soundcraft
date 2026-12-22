//! The offer to recover unsaved work an earlier run left in the autosave folder.

use crate::SoundApp;
use crate::theme::{Tokens, bold};
use egui::{Align2, vec2};

/// Offer the newest leftover autosave, one at a time.
pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let Some(left) = app.leftovers.first().cloned() else { return };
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
                if ui.button(crate::localization::text("Discard")).clicked() {
                    recover = Some(false);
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
    let unit = if n == 1 {
        crate::localization::text(unit)
    } else {
        crate::localization::current_language().plural_time_unit(unit).unwrap_or_else(|| crate::localization::text(unit))
    };
    if n == 1 {
        crate::localized_format!("{n} {unit} ago", n = n, unit = unit)
    } else {
        crate::localized_format!("{n} {unit}s ago", n = n, unit = unit)
    }
}

#[cfg(test)]
mod tests {
    use super::ago;
    use crate::localization::{Language, enter};

    #[test]
    fn relative_age_uses_plural_units_in_hebrew_and_english() {
        assert_eq!(ago(60), "1 minute ago");
        assert_eq!(ago(300), "5 minutes ago");
        let _scope = enter(Language::Hebrew);
        assert_eq!(ago(30), "לפני פחות מדקה");
        assert_eq!(ago(60), "לפני 1 דקה");
        assert_eq!(ago(300), "לפני 5 דקות");
        assert_eq!(ago(3_600), "לפני 1 שעה");
        assert_eq!(ago(7_200), "לפני 2 שעות");
        assert_eq!(ago(86_400), "לפני 1 יום");
        assert_eq!(ago(259_200), "לפני 3 ימים");
    }
}
