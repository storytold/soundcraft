//! File › Dashboard: where work begins. The recent sessions, a new one, or one to open. It comes up by itself when the app
//! starts without a session, until that is switched off in it.

use crate::SoundApp;
use crate::localization::text;
use egui::{Button, RichText, vec2};
use serde_json::json;

/// What was chosen, done once the window is drawn.
enum Chosen {
    New,
    Demo,
    Open,
    Recent(String),
    Clear,
}

pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_dashboard;
    if !open {
        return;
    }
    let mut chosen = None;
    let size = vec2(560.0, 340.0);
    let at = ctx.content_rect().center() - size * 0.5;
    let window = egui::Window::new(text("Dashboard")).id(egui::Id::unique("Dashboard"));
    let shown = window.open(&mut open).default_pos(at).default_size(size).collapsible(false).resizable(false).show(ctx, |ui| chosen = body(app, ui));
    crate::panels::escape_window(ctx, &shown, &mut open);
    app.ui.show_dashboard = open && !matches!(chosen, Some(Chosen::New | Chosen::Demo | Chosen::Open | Chosen::Recent(_)));
    match chosen {
        None => {}
        Some(Chosen::New) => crate::menus::invoke_menu(app, "session.new", "File > New..."),
        Some(Chosen::Demo) => tell(app, "session.new", json!({"template": "demo"})),
        Some(Chosen::Open) => crate::menus::invoke_menu(app, "session.open", "File > Open > Session..."),
        Some(Chosen::Recent(path)) => crate::recent::open_session(app, &path),
        Some(Chosen::Clear) => crate::recent::clear(app),
    }
}

fn tell(app: &mut SoundApp, id: &str, p: serde_json::Value) {
    if let Err(why) = crate::dialogs::run_or_ask(app, id, p) {
        app.ui.say(crate::localization::error_text(&why));
    }
}

fn body(app: &mut SoundApp, ui: &mut egui::Ui) -> Option<Chosen> {
    let mut chosen = None;
    let free = !app.engine.blocked_while_recording("session.open");
    let room = vec2(ui.available_width(), 260.0);
    ui.allocate_ui_with_layout(room, egui::Layout::left_to_right(egui::Align::Min), |ui| {
        ui.vertical(|ui| {
            for (label, hint, choice) in [
                ("New Session...", "Name, sample rate and template", Chosen::New),
                ("Open Session...", "A session on this computer", Chosen::Open),
                ("Demo Session", "A few tracks to try things on", Chosen::Demo),
            ] {
                let button = Button::new(RichText::new(text(label)).size(15.0)).min_size(vec2(170.0, 40.0));
                if ui.add_enabled(free, button).on_hover_text(text(hint)).clicked() {
                    chosen = Some(choice);
                }
            }
        });
        ui.separator();
        ui.vertical(|ui| {
            ui.strong(text("Recent sessions"));
            let there = app.recent_exists();
            if app.ui.recent_sessions.is_empty() {
                ui.label(text("No Recent Sessions"));
            }
            egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                for (path, there) in app.ui.recent_sessions.iter().zip(there) {
                    let name = crate::recent::label(path);
                    let name = if there { name } else { crate::localized_format!("{}  (missing)", name) };
                    let button = Button::new(name).frame(false).truncate().min_size(vec2(ui.available_width(), 22.0));
                    if ui.add_enabled(there && free, button).on_hover_text(path).on_disabled_hover_text(path).clicked() {
                        chosen = Some(Chosen::Recent(path.clone()));
                    }
                }
            });
        });
    });
    ui.separator();
    ui.horizontal(|ui| {
        ui.checkbox(&mut app.ui.dashboard_at_start, text("Show when Orion-Studio starts"));
        if ui.add_enabled(!app.ui.recent_sessions.is_empty(), Button::new(text("Clear Recent"))).clicked() {
            chosen = Some(Chosen::Clear);
        }
    });
    chosen
}
