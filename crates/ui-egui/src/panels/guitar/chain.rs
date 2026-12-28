//! The chain: a card for each effect, in the order the sound goes through them. A card is dragged to another place, its light
//! turns it on and off, and the cards with a plus put another one in.

use super::{
    Align2, Color32, Cx, DIM, Effect, INK, KINDS, Node, PANEL, Rect, Sense, SoundApp, Stroke, StrokeKind, Ui, View, bold, colour, json, pos2,
    rounded_vgradient, run, show_focus, tr, vec2, white, within, word,
};
use soundcraft_dsp::plugins::guitar::catalog::effects;

const CARD: egui::Vec2 = vec2(104.0, 156.0);
const STEP: f32 = CARD.x + 14.0;

pub(super) fn show(app: &mut SoundApp, ui: &mut Ui, cx: &Cx, view: &mut View, r: Rect) {
    ui.painter().rect(r, 5.0, PANEL, Stroke::new(1.0, white(0.07)), StrokeKind::Inside);
    let mut ui = within(ui, r.shrink2(vec2(6.0, 2.0)));
    egui::ScrollArea::horizontal().id_salt("guitar_chain").auto_shrink(false).show(&mut ui, |ui| {
        let count = cx.rig.nodes.len();
        let (all, _) = ui.allocate_exact_size(vec2(STEP * (count as f32 + 1.0), CARD.y + 6.0), Sense::hover());
        let at = |i: usize| Rect::from_min_size(all.min + vec2(2.0 + STEP * i as f32, 5.0), CARD);
        let cable = all.top() + 5.0 + CARD.y * 0.5;
        ui.painter().line_segment([pos2(all.left(), cable), pos2(at(count).left(), cable)], Stroke::new(3.0, Color32::from_rgb(70, 66, 60)));
        let mut moved = None;
        for (i, node) in cx.rig.nodes.iter().enumerate() {
            if let Some(to) = card(app, ui, cx, view, node, i, &at) {
                moved = Some((node.id, to));
            }
        }
        if let Some((id, to)) = moved {
            run(app, cx, "mix.guitar_move", json!({"id": id, "to": to}), None);
        }
        let plus = at(count).shrink2(vec2(24.0, 44.0));
        let mut c = within(ui, plus);
        let sign = egui::Button::new("").min_size(plus.size());
        let menu = egui::containers::menu::MenuButton::from_button(sign).ui(&mut c, |ui| add_menu(app, ui, cx, view, count));
        ui.painter().text(plus.center(), Align2::CENTER_CENTER, "+", bold(26.0), INK);
        menu.0.on_hover_text(tr("Adds a pedal, an amplifier or an effect")).accessible_name(tr("Add an Effect"));
    });
}

/// Every effect by its kind; the chosen one goes to place `at` and is on show.
fn add_menu(app: &mut SoundApp, ui: &mut Ui, cx: &Cx, view: &mut View, at: usize) {
    for (kind, c) in KINDS {
        ui.menu_button(egui::RichText::new(word(kind)).color(c), |ui| {
            for e in effects().iter().filter(|e| e.category == kind) {
                if ui.button(word(&e.name)).clicked() {
                    if let Some(id) = run(app, cx, "mix.guitar_add", json!({"effect": e.kind, "at": at}), None).and_then(|v| v["id"].as_u64()) {
                        view.chosen = id as u32;
                        view.tuner = false;
                    }
                    ui.close();
                }
            }
        });
    }
}

/// One effect. The place it was dropped at, when that is another.
fn card(app: &mut SoundApp, ui: &mut Ui, cx: &Cx, view: &mut View, node: &Node, i: usize, at: &dyn Fn(usize) -> Rect) -> Option<usize> {
    let effect = node.effect();
    let name = effect.map_or_else(|| tr("Unknown Effect"), |e| word(&e.name));
    let c = colour(effect);
    let home = at(i);
    let id = ui.scope_id().with(("guitar_card", node.id));
    let resp = ui.interact(home, id, Sense::click_and_drag());
    let chosen = view.chosen == node.id && !view.tuner;
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, chosen, name));
    if resp.clicked() || resp.drag_started() {
        view.chosen = node.id;
        view.tuner = false;
    }
    // How far it has been dragged, which is no longer told once it is let go.
    let far = id.with("far");
    let mut slid = 0.0;
    if resp.dragged() {
        slid = resp.total_drag_delta().unwrap_or_default().x;
        ui.data_mut(|d| d.insert_temp(far, slid));
    } else if resp.drag_stopped() {
        slid = ui.data_mut(|d| d.remove_temp::<f32>(far)).unwrap_or_default();
    }
    let to = ((home.left() + slid - at(0).left()) / STEP).round().clamp(0.0, cx.rig.nodes.len().saturating_sub(1) as f32) as usize;
    if resp.dragged() && to != i {
        ui.painter().rect_stroke(at(to).expand(3.0), 8.0, Stroke::new(2.0, INK), StrokeKind::Inside);
    }
    let r = home.translate(vec2(slid, 0.0));
    let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(r));
    if resp.dragged() {
        ui.set_opacity(0.85);
    }
    draw(ui, cx, node, effect, r, (c, chosen, resp.hovered()));
    show_focus(ui.painter(), r, &resp);
    switch(app, ui, cx, node, Rect::from_center_size(pos2(r.center().x, r.bottom() - 20.0), vec2(26.0, 26.0)), name);
    resp.context_menu(|ui| {
        if ui.button(tr(if node.on { "Turn Off" } else { "Turn On" })).clicked() {
            run(app, cx, "mix.guitar_set", json!({"id": node.id, "on": !node.on}), None);
            ui.close();
        }
        ui.menu_button(tr("Add After"), |ui| add_menu(app, ui, cx, view, i + 1));
        if ui.button(tr("Duplicate")).clicked() {
            run(app, cx, "mix.guitar_add", json!({"copy": node.id, "at": i + 1}), None);
            ui.close();
        }
        if ui.button(tr("Reset")).clicked() {
            run(app, cx, "mix.guitar_set", json!({"id": node.id, "reset": true}), None);
            ui.close();
        }
        ui.separator();
        for (label, to, can) in [("Move Left", i.wrapping_sub(1), i > 0), ("Move Right", i + 1, i + 1 < cx.rig.nodes.len())] {
            if ui.add_enabled(can, egui::Button::new(tr(label))).clicked() {
                run(app, cx, "mix.guitar_move", json!({"id": node.id, "to": to}), None);
                ui.close();
            }
        }
        ui.separator();
        if ui.button(tr("Remove")).clicked() {
            run(app, cx, "mix.guitar_remove", json!({"id": node.id}), None);
            ui.close();
        }
    });
    if resp.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Delete)) {
        run(app, cx, "mix.guitar_remove", json!({"id": node.id}), None);
    }
    (resp.drag_stopped() && to != i).then_some(to)
}

fn switch(app: &mut SoundApp, ui: &Ui, cx: &Cx, node: &Node, r: Rect, name: &str) {
    let resp = ui.interact(r, ui.scope_id().with(("guitar_switch", node.id)), Sense::click());
    let label = crate::localized_format!("{effect}, on or off", effect = name);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, node.on, &label));
    let p = ui.painter();
    rounded_vgradient(p, r, r.width() * 0.5, Color32::from_rgb(150, 146, 142), Color32::from_rgb(62, 60, 60));
    p.circle_stroke(r.center(), r.width() * 0.5 - 0.5, Stroke::new(1.0, Color32::BLACK));
    p.circle_filled(r.center(), r.width() * 0.3, white(if resp.hovered() { 0.35 } else { 0.18 }));
    show_focus(p, r, &resp);
    if resp.clicked() {
        run(app, cx, "mix.guitar_set", json!({"id": node.id, "on": !node.on}), None);
    }
}

fn draw(ui: &Ui, cx: &Cx, node: &Node, effect: Option<&Effect>, r: Rect, (c, chosen, hovered): (Color32, bool, bool)) {
    let p = ui.painter();
    let lit = if node.on { 1.0 } else { 0.35 };
    let shade = |k: f32| Color32::from_rgb((f32::from(c.r()) * k) as u8, (f32::from(c.g()) * k) as u8, (f32::from(c.b()) * k) as u8);
    p.rect_filled(r.translate(vec2(0.0, 3.0)), 8.0, Color32::from_black_alpha(130));
    rounded_vgradient(p, r, 8.0, shade(0.62 * (0.45 + 0.55 * lit)), shade(0.30 * (0.5 + 0.5 * lit)));
    let edge = if chosen { Stroke::new(2.0, INK) } else { Stroke::new(1.0, white(if hovered { 0.35 } else { 0.12 })) };
    p.rect_stroke(r, 8.0, edge, StrokeKind::Inside);
    // Lit while it is on; a sign in its place when the file it plays is missing.
    let missing = effect.is_none_or(|e| !e.file.is_empty())
        && (node.files.iter().all(String::is_empty) || cx.live.as_ref().and_then(|l| l.loaded(node.id)) == Some(false));
    let light = pos2(r.center().x, r.top() + 12.0);
    if missing {
        p.text(light + vec2(0.0, 3.0), Align2::CENTER_CENTER, "!", bold(20.0), Color32::from_rgb(255, 210, 60));
    } else {
        let glow = Color32::from_rgb(255, 80, 60);
        if node.on {
            for k in 0..4 {
                p.circle_filled(light, 3.0 + 2.0 * k as f32, glow.gamma_multiply(0.16));
            }
        }
        p.circle_filled(light, 3.0, if node.on { glow } else { Color32::from_rgb(60, 30, 28) });
    }
    picture(p, effect.map_or("", |e| e.category.as_str()), Rect::from_center_size(pos2(r.center().x, r.top() + 48.0), vec2(62.0, 46.0)), lit);
    let ink = if node.on { INK } else { DIM };
    let mut job = egui::text::LayoutJob::simple(effect.map_or("?", |e| word(&e.name)).to_owned(), bold(11.5), ink, r.width() - 10.0);
    job.halign = egui::Align::Center;
    let text = p.layout_job(job);
    p.galley(pos2(r.center().x, r.top() + 97.0 - text.size().y * 0.5), text, ink);
}

/// What kind of thing it is, drawn small.
fn picture(p: &egui::Painter, kind: &str, r: Rect, lit: f32) {
    let line = Stroke::new(1.6, INK.gamma_multiply(0.35 + 0.6 * lit));
    let c = r.center();
    let curve = |f: &dyn Fn(f32) -> f32| {
        let points = (0..=40).map(|i| i as f32 / 40.0).map(|x| pos2(egui::lerp(r.x_range(), x), c.y - f(x) * r.height() * 0.42)).collect();
        p.add(egui::Shape::line(points, line));
    };
    let turn = std::f32::consts::TAU;
    match kind {
        "amp" => {
            p.rect_stroke(r, 4.0, line, StrokeKind::Inside);
            p.line_segment([r.left_top() + vec2(0.0, 14.0), r.right_top() + vec2(0.0, 14.0)], line);
            for k in 0..4 {
                p.circle_stroke(r.left_top() + vec2(10.0 + 14.0 * k as f32, 7.5), 2.8, line);
            }
            (1..7).for_each(|k| {
                let x = r.left() + r.width() * k as f32 / 7.0;
                p.line_segment([pos2(x, r.top() + 18.0), pos2(x, r.bottom() - 4.0)], Stroke::new(0.8, line.color));
            });
        }
        "cab" => {
            let r = Rect::from_center_size(c, vec2(46.0, 46.0));
            p.rect_stroke(r, 4.0, line, StrokeKind::Inside);
            for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                p.circle_stroke(c + vec2(x, y) * 11.0, 8.5, line);
                p.circle_filled(c + vec2(x, y) * 11.0, 2.8, line.color);
            }
        }
        "drive" => curve(&|x| (((x * 2.0 * turn).sin() * 3.0).clamp(-1.0, 1.0)) * 0.8),
        "dynamics" => curve(&|x| if x < 0.5 { x * 2.6 - 0.9 } else { 0.4 + (x - 0.5) * 0.5 }),
        "eq" => curve(&|x| 0.8 * (-((x - 0.3) * 9.0).powi(2)).exp() - 0.6 * (-((x - 0.72) * 9.0).powi(2)).exp()),
        "modulation" => {
            curve(&|x| (x * 1.5 * turn).sin() * 0.7);
            curve(&|x| (x * 1.5 * turn + 1.1).sin() * 0.7);
        }
        "delay" => (0..5).for_each(|k| {
            let (x, h) = (r.left() + 6.0 + 12.5 * k as f32, r.height() * 0.45 * 0.68f32.powi(k));
            p.line_segment([pos2(x, c.y - h), pos2(x, c.y + h)], Stroke::new(3.0, line.color));
        }),
        "reverb" => curve(&|x| (x * 9.0 * turn).sin() * (-3.2 * x).exp()),
        "pitch" => (0..4).for_each(|k| {
            let at = r.left_bottom() + vec2(4.0 + 15.0 * k as f32, -6.0 - 11.0 * k as f32);
            p.line_segment([at, at + vec2(11.0, 0.0)], Stroke::new(3.0, line.color));
        }),
        "synth" => curve(&|x| 0.75 - 1.5 * (x * 3.0).fract()),
        _ => {
            p.circle_stroke(c, 16.0, line);
            p.line_segment([c, c + vec2(9.0, -10.0)], line);
        }
    }
}
