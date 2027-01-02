//! The button at the left of the Mix window's horizontal scroll bar, whose menu shows and hides the strips' sections.
//! Its rows are those of View › Mix Window Views and run the same command.

use crate::SoundApp;
use crate::controls::EditorUi as _;
use crate::menus::{mix_section_id, mix_view_labels};
use crate::theme::Tokens;
use crate::widgets::{button_menu, expose_menu_button, key, key_fill};
use egui::{Rect, Sense, Ui, pos2, vec2};
use serde_json::json;

/// The height of the row at the foot of the Mix with the button and the horizontal scroll bar, and the width of the
/// vertical one.
pub(super) const BAR_H: f32 = 18.0;
const BUTTON_W: f32 = 40.0;

/// The Mix window's scroll bars: beside the strips, never over them, [`BAR_H`] across with their margins.
pub(super) fn scroll_style(style: egui::style::ScrollStyle) -> egui::style::ScrollStyle {
    let margin = 3.0;
    egui::style::ScrollStyle {
        floating: false,
        foreground_color: false,
        bar_inner_margin: margin,
        bar_outer_margin: margin,
        bar_width: BAR_H - 2.0 * margin,
        ..style
    }
}

/// Draws the button at the left of `row` and returns its place.
pub(super) fn show(app: &mut SoundApp, ui: &mut Ui, row: Rect) -> Rect {
    let t = Tokens::current();
    let r = Rect::from_min_size(row.min, vec2(BUTTON_W, row.height()));
    let resp = ui.interact(r, ui.scope_id().with("mix_sections"), Sense::click());
    let name = crate::localization::text("Show or hide strip sections");
    expose_menu_button(&resp, name);
    key(ui.painter(), r, &resp, key_fill(&resp));
    let icon = Rect::from_center_size(pos2(r.min.x + 14.0, r.center().y), vec2(14.0, 14.0));
    crate::icons::draw(ui.painter(), icon, "sections", t.text);
    let arrow = Rect::from_center_size(pos2(r.max.x - 10.0, r.center().y), vec2(12.0, 12.0));
    crate::icons::draw(ui.painter(), arrow, "triangle_down", t.text);
    let resp = resp.on_hover_text(name);
    // Stays open, so several sections can be switched in one go.
    button_menu(&resp, true, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
        let mut picked = None;
        // Meters and Faders is left out: every strip has them, and its switch hides nothing.
        let sections = mix_view_labels().map(|label| (label, mix_section_id(label))).filter(|(_, id)| !matches!(*id, "all" | "minimal" | "meters"));
        for (label, id) in sections {
            let mut on = app.ui.mix_views.iter().any(|v| v == id);
            // egui's own box, as in the Edit window's lists: in an egui menu, Tab and the arrow keys don't leave a shared one.
            if ui.checkbox(&mut on, crate::localization::text(label)).changed() {
                picked = Some(id);
            }
        }
        ui.rule();
        for (label, id) in [("All", "all"), ("Minimal", "minimal")] {
            if ui.button(crate::localization::text(label)).clicked() {
                picked = Some(id);
            }
        }
        if let Some(section) = picked {
            let _ = app.run("view.mix_section", json!({ "section": section }));
        }
    });
    let open = egui::Popup::is_id_open(&resp.ctx, egui::Popup::default_response_id(&resp));
    resp.ctx.accesskit_node_builder(resp.id, |node| node.set_expanded(open));
    r
}
