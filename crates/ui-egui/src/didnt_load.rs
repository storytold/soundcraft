//! The plugins a scan couldn't load, as the plugin menus and the Insert Plugin panel show them: one line with how many,
//! that opens to each one's name and the reason. Nothing is shown while every plugin loads.

use crate::SoundApp;
use crate::controls::EditorUi as _;
use crate::theme::Tokens;
use egui::{Rect, RichText, Sense, Ui, pos2, vec2};
use serde_json::{Value, json};
use std::sync::Arc;

/// A plugin file a scan couldn't load.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Failed {
    /// The file's name without its ending, which is the plugin's as far as it is known.
    pub(crate) name: String,
    why: String,
}

/// The `failures` of a `plugins.list` reply, by name.
pub(crate) fn read(list: &Value) -> Arc<Vec<Failed>> {
    let mut all: Vec<Failed> = list["failures"].as_array().into_iter().flatten().filter_map(Failed::from_value).collect();
    all.sort_by_cached_key(|f| f.name.to_lowercase());
    Arc::new(all)
}

impl Failed {
    fn from_value(v: &Value) -> Option<Self> {
        let path = v["path"].as_str()?;
        let name = std::path::Path::new(path).file_stem().map_or_else(|| path.to_owned(), |n| n.to_string_lossy().into_owned());
        // The reason stands on its own here, not behind "Failed:", so it starts as a sentence does.
        let why = crate::localization::text(v["reason"].as_str().unwrap_or_default());
        let mut letters = why.chars();
        let why = letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default();
        Some(Self { name, why })
    }
}

fn title(n: usize) -> String {
    if n == 1 {
        crate::localization::text("1 plugin didn't load").to_owned()
    } else {
        crate::localized_format!("{count} plugins didn't load", count = n)
    }
}

/// Each name with its reason under it, scrolled when there are more than fit in `height`. Returns how high they all are.
fn names(ui: &mut Ui, failed: &[Failed], height: f32) -> f32 {
    let t = Tokens::current();
    let list = egui::ScrollArea::vertical().id_salt("didnt-load").max_height(height).auto_shrink([false, true]).show(ui, |ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        ui.spacing_mut().item_spacing.y = 2.0;
        for (i, f) in failed.iter().enumerate() {
            if i > 0 {
                ui.add_space(8.0);
            }
            ui.caption(RichText::new(&f.name).strong().color(t.text));
            ui.caption(RichText::new(&f.why).color(t.text_dim));
        }
    });
    list.content_size.y
}

fn manager_label() -> &'static str {
    crate::localization::text("Show in Plugin Manager…")
}

/// The Plugin Manager with only the files that didn't load, where each can be tried again.
pub(crate) fn show_in_manager(app: &mut SoundApp) {
    let _ = app.run("window.plugins", json!({"show": "failed"}));
}

/// The line at the end of a plugin menu, which opens to the side.
pub(crate) fn menu(app: &mut SoundApp, ui: &mut Ui, failed: &[Failed]) {
    if failed.is_empty() {
        return;
    }
    ui.rule();
    ui.menu_button(title(failed.len()), |ui| {
        ui.set_width(330.0);
        names(ui, failed, 320.0);
        ui.rule();
        if ui.action(manager_label()).clicked() {
            show_in_manager(app);
            ui.close();
        }
    });
}

/// The same in the Insert Plugin panel, where it folds open in place.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Fold {
    open: bool,
    /// How high the names were when they were last drawn.
    names: f32,
}

const LINE: f32 = 24.0;
const BUTTON: f32 = 26.0;
const MARGIN: f32 = 6.0;

impl Fold {
    /// The part at the bottom of `body` that it takes: what the list of plugins can spare when it is open.
    pub(crate) fn area(&self, body: Rect, failed: &[Failed]) -> Rect {
        let height = match (failed.is_empty(), self.open) {
            (true, _) => 0.0,
            (false, false) => LINE + 2.0 * MARGIN,
            (false, true) => (LINE + self.names + BUTTON + 5.0 * MARGIN).min(0.5 * body.height()),
        };
        Rect::from_min_max(pos2(body.min.x, body.max.y - height), body.max)
    }

    /// Returns whether the Plugin Manager was asked for, and the responses of its controls.
    pub(crate) fn show(&mut self, ui: &mut Ui, failed: &[Failed]) -> (bool, Vec<egui::Response>) {
        let t = Tokens::current();
        ui.spacing_mut().item_spacing.y = MARGIN;
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), LINE), Sense::hover());
        let line = ui.interact(r, egui::Id::unique("plugin-slot-didnt-load"), Sense::click());
        let c = pos2(r.min.x + 5.0, r.center().y);
        let arrow = if self.open {
            vec![c + vec2(-4.0, -2.5), c + vec2(4.0, -2.5), c + vec2(0.0, 3.0)]
        } else {
            vec![c + vec2(-2.5, -4.0), c + vec2(3.0, 0.0), c + vec2(-2.5, 4.0)]
        };
        let words = title(failed.len());
        let p = ui.painter();
        p.add(egui::Shape::convex_polygon(arrow, t.text_dim, egui::Stroke::NONE));
        p.text(pos2(r.min.x + 16.0, r.center().y), egui::Align2::LEFT_CENTER, &words, crate::theme::regular(12.5), t.text);
        if line.has_focus() {
            p.rect_stroke(r, 2.0, egui::Stroke::new(1.5, t.accent), egui::StrokeKind::Inside);
        }
        line.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &words));
        let open = self.open;
        ui.ctx().accesskit_node_builder(line.id, |node| node.set_expanded(open));
        if line.clicked() {
            self.open = !open;
            ui.ctx().request_repaint();
        }
        if !open {
            return (false, vec![line]);
        }
        let high = names(ui, failed, ui.available_height() - BUTTON - MARGIN);
        if (high - self.names).abs() > 0.5 {
            self.names = high;
            ui.ctx().request_repaint();
        }
        let manager = ui.action(manager_label());
        (manager.clicked(), vec![line, manager])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT as _, Queryable as _};

    fn list(n: usize) -> Arc<Vec<Failed>> {
        let failures: Vec<_> =
            (0..n).map(|i| json!({"format": "vst3", "path": format!("/plugins/Echo {i:02}.vst3"), "reason": "it needs another file"})).collect();
        read(&json!({"failures": failures}))
    }

    #[test]
    fn a_file_is_named_without_its_ending_and_its_reason_is_a_sentence() {
        let v = json!({"failures": [
            {"format": "vst3", "path": "/plugins/Tape 1.5.vst3", "reason": "it needs another file"},
            {"format": "clap", "path": "/plugins/echo.clap", "reason": "ärger"},
            {"format": "clap"},
        ]});
        let all = read(&v);
        let shown: Vec<_> = all.iter().map(|f| (f.name.as_str(), f.why.as_str())).collect();
        assert_eq!(shown, [("echo", "Ärger"), ("Tape 1.5", "It needs another file")]);
        assert!(read(&json!({})).is_empty());
    }

    #[test]
    fn the_menu_line_leads_to_the_failed_plugins_in_the_manager() {
        let app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let failed = list(1);
        let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(900.0, 500.0)).build_ui_state(
            move |ui, app: &mut SoundApp| {
                ui.menu_button("Plugins", |ui| menu(app, ui, &failed));
            },
            app,
        );
        h.get_by_label("Plugins").click();
        h.run_steps(4);
        h.get_by_label_contains("1 plugin didn't load").click();
        h.run_steps(4);
        assert!(h.query_by_label("Echo 00").is_some() && h.query_by_label("It needs another file").is_some());
        h.get_by_label(manager_label()).click();
        h.run_steps(4);
        assert!(h.state().ui.show_plugins && h.state().plugin_manager.show == crate::plugin_manager::Show::Failed);
        assert!(h.query_by_label("Echo 00").is_none(), "the menu closes");
    }

    #[test]
    fn the_panel_line_opens_by_keyboard_and_leaves_the_plugin_list_half_the_room() {
        let failed = list(40);
        let body = Rect::from_min_size(pos2(0.0, 0.0), vec2(320.0, 600.0));
        let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(body.size()).build_ui_state(
            {
                let failed = Arc::clone(&failed);
                move |ui, fold: &mut Fold| {
                    let area = fold.area(body, &failed);
                    ui.scope_builder(egui::UiBuilder::new().max_rect(area.shrink2(vec2(12.0, MARGIN))), |ui| fold.show(ui, &failed));
                }
            },
            Fold::default(),
        );
        assert!(h.query_by_label(manager_label()).is_none(), "closed at first");
        let line = h.get_by_label("40 plugins didn't load");
        assert_eq!(line.accesskit_node().data().is_expanded(), Some(false));
        line.focus();
        h.run_steps(2);
        h.key_press(egui::Key::Space);
        h.run_steps(6);
        assert_eq!(h.get_by_label("40 plugins didn't load").accesskit_node().data().is_expanded(), Some(true));
        let area = h.state().area(body, &failed);
        assert!(area.height() <= 0.5 * body.height());
        assert!(area.contains_rect(h.get_by_label(manager_label()).rect()), "the button stays in sight under a long list");
        assert!(h.state().area(body, &[]).height() == 0.0, "nothing where every plugin loads");
    }
}
