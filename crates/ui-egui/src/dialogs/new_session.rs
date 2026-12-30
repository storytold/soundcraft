//! The look of New Session, which is the Dashboard's: its band with the logo, a card for each starting point, and its foot.
//! The form itself, its values and its answer are [`setup_forms`](super::setup_forms)'.

use crate::dashboard::{self, Icon, ROUND};
use crate::localization::text;
use crate::theme::{self, Tokens};
use craft_ui::patterns::form_dialogs::{DialogFields, FieldValue};
use egui::accesskit::Role;
use egui::{Color32, CornerRadius, Key, Modifiers, Painter, Rect, Response, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use std::sync::Arc;

/// The width of the form's rows.
const WIDTH: f32 = 640.0;

/// The dialog's own theme: Orion-Studio's, its buttons the Dashboard's rectangles rather than round-ended.
pub(super) fn theme_scope() -> craft_ui::runtime::env::ThemeScope {
    let mut theme = (*theme::shared_theme()).clone();
    let plain = craft_theme::ShapeSeed { radius: None, radius_offset: None, button_radius: None, edge: None, knob: None, wells: None };
    theme.shape = Some(craft_theme::ShapeSeed { button_radius: Some(4.0), ..theme.shape.unwrap_or(plain) });
    craft_ui::runtime::env::ThemeScope::new().theme(Arc::new(theme))
}

/// Where the dialog is in this pass: `row`, one of its rows, has moved with it since the last one, whose place egui knows.
/// `None` in the first pass.
fn dialog_rect(ui: &Ui, name: &'static str, row: Rect) -> Option<Rect> {
    let ctx = ui.ctx();
    let layer = ui.layer_id().id;
    let area = ctx.memory(|m| m.area_rect(layer));
    let key = layer.with(name);
    let was: Option<(Rect, Option<Rect>)> = ctx.data(|d| d.get_temp(key));
    ctx.data_mut(|d| d.insert_temp(key, (row, area)));
    if was.is_none_or(|(_, a)| a != area) {
        ctx.request_repaint();
    }
    let (was, _) = was?;
    Some(area?.translate(row.min - was.min))
}

/// A painter for all of the dialog, not only its rows.
fn whole(ui: &Ui, dialog: Rect) -> Painter {
    Painter::new(ui.ctx().clone(), ui.layer_id(), dialog)
}

/// The Dashboard's band, in place of the title row: it is painted over that row, whose title a screen reader still says
/// and whose close button still takes the click.
pub(super) fn band(ui: &mut Ui, title: &str) -> Response {
    let (row, resp) = ui.allocate_exact_size(vec2(WIDTH.min(ui.available_width()), 50.0), Sense::hover());
    let Some(dialog) = dialog_rect(ui, "band", row) else { return resp };
    let p = whole(ui, dialog);
    let band = Rect::from_min_max(dialog.min, pos2(dialog.max.x, row.max.y)).shrink2(vec2(1.0, 0.0));
    let band = Rect::from_min_max(band.min + vec2(0.0, 1.0), band.max);
    let cross = dashboard::title_band(&p, band, title);
    let over = ui.ctx().pointer_hover_pos().is_some_and(|at| cross.contains(at));
    dashboard::cross(&p, cross, if over { 1.0 } else { 0.0 });
    resp
}

/// The strip behind the dialog's buttons, painted from the last row, before them.
pub(super) fn foot(ui: &Ui, last: Rect) {
    let Some(dialog) = dialog_rect(ui, "foot", last) else { return };
    let t = Tokens::current();
    let strip = Rect::from_min_max(pos2(dialog.min.x + 1.0, dialog.max.y - 50.0), dialog.max - vec2(1.0, 1.0));
    let p = whole(ui, dialog);
    p.rect_filled(strip, CornerRadius { nw: 0, ne: 0, sw: ROUND, se: ROUND }, t.toolbar_bg);
    p.hline(strip.x_range(), strip.min.y, Stroke::new(1.0, t.border));
}

/// A starting point: its id, its name and what it is.
#[derive(Clone)]
pub(super) struct Start {
    pub id: String,
    pub name: String,
    pub detail: String,
}

/// The starting points as cards, the picked one lit: Blank and Demo side by side, and the user's templates in a list under
/// them, or the `hint` that says why there are none. A radio group: the arrows move, Enter, Space or a click picks into the field `key`. Says whether one was picked.
pub(super) fn starts(ui: &mut Ui, fields: &mut DialogFields, key: &str, starts: &[Start], hint: Option<&str>) -> (Response, bool) {
    let width = WIDTH.min(ui.available_width());
    let picked = fields.text(key).unwrap_or("blank").to_owned();
    let (built_in, saved) = starts.split_at(starts.len().min(2));
    let mut chosen = None;
    let mut cards = Vec::with_capacity(starts.len());
    let resp = ui
        .vertical(|ui| {
            ui.spacing_mut().item_spacing = vec2(12.0, 4.0);
            let (heading, _) = ui.allocate_exact_size(vec2(width, 22.0), Sense::hover());
            ui.painter().text(heading.left_center(), egui::Align2::LEFT_CENTER, text("Start from"), theme::bold(13.5), Tokens::current().text);
            ui.horizontal(|ui| {
                for (start, icon) in built_in.iter().zip([Icon::New, Icon::Note]) {
                    cards.push(card(ui, vec2((width - 12.0) * 0.5, 58.0), icon, start, picked == start.id));
                }
            });
            if let Some(hint) = hint {
                ui.add(egui::Label::new(egui::RichText::new(hint).size(12.0).color(Tokens::current().text_dim)).wrap());
            }
            if !saved.is_empty() {
                ui.add_space(4.0);
                egui::ScrollArea::vertical().id_salt("templates").max_height(4.0 * 46.0).show(ui, |ui| {
                    for start in saved {
                        cards.push(card(ui, vec2(width, 42.0), Icon::Folder, start, picked == start.id));
                    }
                });
            }
        })
        .response;
    for (at, (card, start)) in cards.iter().zip(starts).enumerate() {
        if card.clicked() {
            chosen = Some(start.id.clone());
        }
        if !card.has_focus() {
            continue;
        }
        // The arrows are the group's, and Enter picks rather than pressing Create.
        let arrows = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
        ui.memory_mut(|m| m.set_focus_lock_filter(card.id, arrows));
        let pressed = |keys: [Key; 2]| ui.input_mut(|i| keys.into_iter().any(|key| i.consume_key(Modifiers::NONE, key)));
        let to = if pressed([Key::ArrowDown, Key::ArrowRight]) {
            Some((at + 1) % cards.len())
        } else if pressed([Key::ArrowUp, Key::ArrowLeft]) {
            Some((at + cards.len() - 1) % cards.len())
        } else {
            None
        };
        if let Some(to) = to.and_then(|to| cards.get(to)) {
            to.request_focus();
            to.scroll_to_me(None);
            break;
        }
        if pressed([Key::Enter, Key::Space]) {
            chosen = Some(start.id.clone());
        }
    }
    let any = chosen.is_some();
    if let Some(id) = chosen {
        fields.set(key, FieldValue::Text(id));
    }
    (resp, any)
}

fn card(ui: &mut Ui, size: egui::Vec2, icon: Icon, start: &Start, on: bool) -> Response {
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(Role::RadioButton, true, on, &start.name));
    let _ = ui.ctx().accesskit_node_builder(resp.id, |node| node.set_description(start.detail.as_str()));
    let lit = ui.ctx().animate_bool_with_time(resp.id.with("lit"), resp.hovered() || resp.has_focus(), 0.12);
    dashboard::paint_card(ui.painter(), r, icon, [&start.name, &start.detail], on, lit);
    if resp.has_focus() {
        ui.painter().rect_stroke(
            r.shrink(2.0),
            3.0,
            Stroke::new(1.0, if on { Color32::WHITE } else { Tokens::current().text_dim }),
            StrokeKind::Inside,
        );
    }
    resp
}
