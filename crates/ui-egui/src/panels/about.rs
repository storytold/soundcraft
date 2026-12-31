use super::{SoundApp, bold, mono, vec2};
use crate::controls::EditorUi as _;

/// About window tabs for version information, contributors and models.
pub(super) fn about(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_about;
    if !open {
        return;
    }
    let tab_id = egui::Id::unique("about_tab");
    let window = egui::Window::new(crate::localization::text("About SoundCraft"))
        .id(egui::Id::unique("About SoundCraft"))
        .default_size(vec2(820.0, 420.0))
        .collapsible(false);
    crate::os_dialog::tool(ctx, window, &mut open, "About SoundCraft", crate::os_dialog::Size::Free(vec2(820.0, 420.0), egui::Vec2::ZERO), |ui| {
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
                ui.caption(egui::RichText::new(channel).font(bold(22.0)));
                ui.add(crate::controls::report_text(crate::localized_format!("Version {}", crate::build_version())));
                if crate::os_window::identity() == crate::os_window::LaunchIdentity::NightlyV1 {
                    ui.caption(crate::localization::text("Updated by ArtCraft Launcher."));
                    ui.web_link(crate::localization::text("Report a problem"), "https://github.com/storytold/soundcraft/issues");
                }
                ui.caption(crate::localization::text("An open-source digital audio workstation from the ArtCraft team."));
                ui.caption(crate::localization::text("Dual-licensed MIT OR Apache-2.0. Made with Rust and egui."));
                ui.web_link("getartcraft.com/apps/soundcraft", "https://getartcraft.com/apps/soundcraft");
                ui.web_link(crate::localization::text("Join us on Discord"), "https://discord.gg/artcraft");
            }
        }
    });
    app.ui.show_about = open;
}

pub(super) fn session_info(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_session_info;
    if !open {
        return;
    }
    let window = egui::Window::new(crate::localization::text("Session Info")).id(egui::Id::unique("Session Info")).default_size(vec2(480.0, 360.0));
    crate::os_dialog::tool(ctx, window, &mut open, "Session Info", crate::os_dialog::Size::Free(vec2(480.0, 360.0), egui::Vec2::ZERO), |ui| {
        let text = soundcraft_engine::inspect::session_text(&app.engine);
        // Fills the window, so the scroll bar sits at its right edge rather than after the text.
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.add(crate::controls::report_text(egui::RichText::new(text).font(mono(11.0))));
        });
    });
    app.ui.show_session_info = open;
}

#[cfg(test)]
mod tests {
    use crate::{Services, SoundApp};
    use egui::{Event, Modifiers, PointerButton, vec2};
    use egui_kittest::{Harness, kittest::Queryable as _};

    #[test]
    fn session_info_text_can_be_selected_and_copied() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.ui.show_session_info = true;
        let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(1200.0, 800.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        let info = h.get_by_label_contains("SESSION NAME:");
        let rect = info.rect();
        let start = egui::pos2(rect.left() + 4.0, rect.top() + 6.0);
        let end = egui::pos2(rect.right() - 4.0, rect.top() + 6.0);
        h.event(Event::PointerMoved(start));
        h.event(Event::PointerButton { pos: start, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        h.run_steps(1);
        h.event(Event::PointerMoved(end));
        h.run_steps(1);
        h.event(Event::PointerButton { pos: end, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        h.run_steps(2);
        h.event(Event::Copy);
        h.run_steps(1);
        let copied = h.output().platform_output.commands.iter().find_map(|c| match c {
            egui::OutputCommand::CopyText(text) => Some(text.as_str()),
            _ => None,
        });
        assert!(copied.is_some_and(|t| !t.is_empty()), "dragging across Session Info text and copying copies selected text");
    }

    #[test]
    fn about_version_can_be_selected_and_copied() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.ui.show_about = true;
        let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(1200.0, 800.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        let expected = format!("Version {}", crate::build_version());
        let rect = h.get_by_label(&expected).rect();
        let start = egui::pos2(rect.left() + 2.0, rect.center().y);
        let end = egui::pos2(rect.right() - 2.0, rect.center().y);
        h.event(Event::PointerMoved(start));
        h.event(Event::PointerButton { pos: start, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        h.step();
        h.event(Event::PointerMoved(end));
        h.step();
        h.event(Event::PointerButton { pos: end, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        h.step();
        h.event(Event::Copy);
        h.step();
        let copied = h.output().platform_output.commands.iter().find_map(|c| match c {
            egui::OutputCommand::CopyText(text) => Some(text.as_str()),
            _ => None,
        });
        assert!(copied.is_some_and(|t| !t.is_empty() && expected.contains(t)), "About version should copy selected text, got {copied:?}");
    }
}
