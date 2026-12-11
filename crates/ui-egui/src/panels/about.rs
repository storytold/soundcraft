use super::{SoundApp, bold, mono, vec2};

/// About window tabs for version information, contributors and models.
pub(super) fn about(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_about;
    if !open {
        return;
    }
    let tab_id = egui::Id::unique("about_tab");
    let window = egui::Window::new(crate::localization::text("About SoundCraft"))
        .id(egui::Id::unique("About SoundCraft"))
        .open(&mut open)
        .default_size(vec2(820.0, 420.0))
        .collapsible(false);
    if crate::os_dialog::show(
        ctx,
        window,
        crate::localization::text("About SoundCraft"),
        false,
        crate::os_dialog::Size::Free(vec2(820.0, 420.0)),
        |ui| {
            let mut tab = ui.data_mut(|d| d.get_temp::<u8>(tab_id)).unwrap_or(0);
            let labels = ["About", "Contributors", "Models"].map(|l| egui::RichText::new(crate::localization::text(l)));
            if let Some(i) = crate::preferences::folder_tabs(ui, "about_tabs", labels, usize::from(tab)) {
                tab = i as u8;
            }
            ui.data_mut(|d| d.insert_temp(tab_id, tab));
            ui.add_space(6.0);
            match tab {
                1 => crate::credits::contributors_ui(ui),
                2 => crate::credits::models_ui(ui),
                _ => {
                    let channel = crate::os_window::name_for(crate::os_window::identity());
                    ui.label(egui::RichText::new(channel).font(bold(22.0)));
                    ui.label(crate::localized_format!("Version {}", crate::build_version()));
                    if crate::os_window::identity() == crate::os_window::LaunchIdentity::NightlyV1 {
                        ui.label(crate::localization::text("Updated by ArtCraft Launcher."));
                        ui.hyperlink_to(crate::localization::text("Report a problem"), "https://github.com/storytold/soundcraft/issues");
                    }
                    ui.label(crate::localization::text("An open-source digital audio workstation from the ArtCraft team."));
                    ui.label(crate::localization::text("Dual-licensed MIT OR Apache-2.0. Made with Rust and egui."));
                    ui.hyperlink_to("getartcraft.com/apps/soundcraft", "https://getartcraft.com/apps/soundcraft");
                    ui.hyperlink_to(crate::localization::text("Join us on Discord"), "https://discord.gg/artcraft");
                }
            }
        },
    ) {
        open = false;
    }
    app.ui.show_about = open;
}

pub(super) fn session_info(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_session_info;
    if !open {
        return;
    }
    let window = egui::Window::new(crate::localization::text("Session Info"))
        .id(egui::Id::unique("Session Info"))
        .open(&mut open)
        .default_size(vec2(480.0, 360.0));
    if crate::os_dialog::show(ctx, window, crate::localization::text("Session Info"), false, crate::os_dialog::Size::Free(vec2(480.0, 360.0)), |ui| {
        let text = soundcraft_engine::inspect::session_text(&app.engine);
        // Fills the window, so the scroll bar sits at its right edge rather than after the text.
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.label(egui::RichText::new(text).font(mono(11.0)));
        });
    }) {
        open = false;
    }
    app.ui.show_session_info = open;
}
