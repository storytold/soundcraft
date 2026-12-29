//! Track › Change Track Width › Show / Hide: which of the formats that menu lists.

use crate::SoundApp;
use crate::localization::text;
use egui::vec2;

pub(crate) const MENU: &str = "Track > Change Track Width";
/// The item that opens the window; it always stays.
pub(crate) const ITEM: &str = "Track > Change Track Width > Show / Hide...";

/// Whether the menu leaves the item at `path` out.
pub(crate) fn hidden(app: &SoundApp, path: &str) -> bool {
    path != ITEM && path.strip_prefix(MENU).and_then(|rest| rest.strip_prefix(" > ")).is_some_and(|f| app.ui.hidden_widths.iter().any(|h| h == f))
}

pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_track_widths;
    if !open {
        return;
    }
    let formats: Vec<String> =
        crate::menus::labels_under(MENU).into_iter().filter(|label| Some(label.as_str()) != ITEM.rsplit(" > ").next()).collect();
    let window = crate::window_style::window(text("Track Widths Shown"))
        .id(egui::Id::unique("Track Widths Shown"))
        .default_pos(ctx.content_rect().center() - egui::vec2(160.0, 190.0));
    let shown = window.open(&mut open).default_size(vec2(320.0, 380.0)).show(ctx, |ui| {
        ui.label(text("The formats Track › Change Track Width lists."));
        ui.horizontal(|ui| {
            if ui.button(text("Show All")).clicked() {
                app.ui.hidden_widths.clear();
            }
            if ui.button(text("Only Mono and Stereo")).clicked() {
                app.ui.hidden_widths = formats.iter().filter(|f| !matches!(f.as_str(), "Mono" | "Stereo")).cloned().collect();
            }
        });
        ui.separator();
        egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
            for f in &formats {
                let mut on = !app.ui.hidden_widths.contains(f);
                if ui.checkbox(&mut on, text(f)).changed() {
                    app.ui.hidden_widths.retain(|h| h != f);
                    if !on {
                        app.ui.hidden_widths.push(f.clone());
                    }
                }
            }
        });
    });
    crate::panels::escape_window(ctx, &shown, &mut open);
    app.ui.show_track_widths = open;
}
