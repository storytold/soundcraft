use super::{SoundApp, bold, vec2};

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
            #[cfg(not(target_arch = "wasm32"))]
            crate::app_update::section(app, ui);
        });
    super::escape::window(ctx, &shown, &mut open);
    app.ui.show_about = open;
}
