use super::{SoundApp, bold, mono, vec2};

/// The name and version of the app. The licences it is under come with it as files (LICENSE-MIT, LICENSE-APACHE, NOTICE).
pub(super) fn about(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_about;
    if !open {
        return;
    }
    let shown = crate::window_style::window(crate::localization::text("About Orion-Studio"))
        .id(egui::Id::unique("About Orion-Studio"))
        .open(&mut open)
        .default_size(vec2(360.0, 120.0))
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            ui.label(egui::RichText::new("Orion-Studio").font(bold(22.0)));
            ui.label(crate::localized_format!("Version {}", crate::build_version()));
        });
    super::escape::window(ctx, &shown, &mut open);
    app.ui.show_about = open;
}

pub(super) fn session_info(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_session_info;
    if !open {
        return;
    }
    let shown = crate::window_style::window(crate::localization::text("Session Info"))
        .id(egui::Id::unique("Session Info"))
        .open(&mut open)
        .default_size(vec2(480.0, 360.0))
        .show(ctx, |ui| {
            let text = soundcraft_engine::inspect::session_text(&app.engine);
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.label(egui::RichText::new(text).font(mono(11.0)));
            });
        });
    super::escape::window(ctx, &shown, &mut open);
    app.ui.show_session_info = open;
}
