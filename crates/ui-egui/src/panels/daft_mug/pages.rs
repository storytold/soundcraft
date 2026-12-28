//! The options and the terms.

use super::style::{self, DIM, INK, Look};
use super::{Cx, Page, View, sound, turn_to};
use crate::SoundApp;
use crate::localization::text as tr;
use egui::{Align2, Rect, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_dsp::plugins::daft_mug::INFO;

/// The way back to the pads, and the page's title. The room under them.
pub(super) fn top(ui: &Ui, cx: &Cx<'_>, view: &mut View, r: Rect, title: &str) -> Rect {
    style::page(ui, r);
    let r = r.shrink2(vec2(24.0, 12.0));
    let back = Rect::from_min_size(r.min + vec2(0.0, 4.0), vec2(120.0, 36.0));
    let room = Rect::from_min_max(pos2(back.right() + 26.0, r.top()), pos2(r.right(), r.top() + 44.0));
    style::fit(ui.painter(), room, egui::Align::Min, title, style::strong(23.0), INK, 1);
    if style::button(ui, back, tr("Back"), Look::Glass, None, true).clicked() {
        turn_to(cx, view, Page::Pads);
    }
    r.with_min_y(r.top() + 52.0)
}

pub(super) fn options(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, r: Rect) {
    let area = top(ui, cx, view, r, tr("Options"));
    egui::ScrollArea::vertical().auto_shrink(false).show(&mut ui.new_child(egui::UiBuilder::new().max_rect(area)), |ui| {
        let wide = ui.available_width().min(820.0);
        let (all, _) = ui.allocate_exact_size(vec2(wide, 560.0), egui::Sense::hover());
        let p = ui.painter().clone();
        let body = style::card(&p, all.with_max_y(all.top() + 290.0), tr("VOICES"));
        let row = |r: Rect, i: usize| Rect::from_min_size(r.min + vec2(0.0, i as f32 * 36.0), vec2(r.width(), 36.0));
        let line = |app: &mut SoundApp, ui: &mut Ui, id: &str, name: &str, tip: &str, r: Rect| {
            if let Some(p) = INFO.param(id) {
                sound::line_of(app, ui, cx, p, (name, tip), (r, 170.0), true);
            }
        };
        line(app, ui, "global_maxvoices", "Most voices", "How many sounds play at once, of all pads", row(body, 0));
        line(app, ui, "global_voicesperpad", "Voices for each pad", "How many times one pad sounds at once", row(body, 1));
        let steal = row(body, 2).translate(vec2(0.0, 8.0));
        p.text(steal.left_center(), Align2::LEFT_CENTER, tr("When there are too many"), style::font(13.0), DIM);
        let choices: Vec<String> = INFO.param("global_steal").map_or(&[][..], |p| p.choices).iter().map(|c| tr(c).to_owned()).collect();
        let at = Rect::from_min_size(steal.min + vec2(170.0, 3.0), vec2(300.0, 30.0));
        let now = cx.shared("global_steal").round() as usize;
        if let Some(i) = style::combo(ui, at, tr("When there are too many"), Look::Glass, Some(now), &choices) {
            let _ = app.run("mix.instrument_param", json!({"track": cx.tid.0, "param": "global_steal", "value": i}));
        }
        let help = Rect::from_min_max(pos2(body.left(), steal.bottom() + 12.0), body.max);
        for (i, text) in [
            "Cut the oldest: the voice that has played the longest fades in 4 ms to make room.",
            "Cut the quietest: the voice that is heard the least fades.",
            "Leave out the new note: what plays is never cut.",
            "These settings are saved with the session.",
        ]
        .into_iter()
        .enumerate()
        {
            p.text(help.min + vec2(0.0, i as f32 * 19.0), Align2::LEFT_TOP, tr(text), style::font(13.0), DIM);
        }
        let out = style::card(&p, Rect::from_min_size(pos2(all.left(), all.top() + 304.0), vec2(wide, 186.0)), tr("OUTPUT"));
        line(app, ui, "global_master", "Master volume", "The level of all pads, before the limiter", row(out, 0));
        line(app, ui, "global_ceiling", "Limiter ceiling", "The output never goes over this level", row(out, 1));
        let on = cx.shared("global_limiter") >= 0.5;
        let key = Rect::from_min_size(row(out, 2).min + vec2(170.0, 6.0), vec2(380.0, 32.0));
        let resp = style::button(ui, key, tr("Output limiter (against clipping)"), Look::Glass, Some(on), true);
        if resp.on_hover_text(tr("It looks 1.5 ms ahead, a delay that is always the same.")).clicked() {
            let _ = app.run("mix.instrument_param", json!({"track": cx.tid.0, "param": "global_limiter", "value": f32::from(u8::from(!on))}));
        }
        let terms = Rect::from_min_size(pos2(all.left(), all.top() + 504.0), vec2(240.0, 38.0));
        if style::button(ui, terms, tr("Terms of Use..."), Look::Glass, None, true).clicked() {
            turn_to(cx, view, Page::Terms);
        }
    });
}

/// By the author of Daft Mug, in his words. What concerns services this app doesn't have is left out.
const TERMS: [(&str, &str); 5] = [
    ("1. Éditeur du logiciel", "Oxy Gen Prod. (c) Philippe Marin - 2026"),
    (
        "2. Licence de Daft Mug : gratuit et non commercial",
        "Daft Mug est gratuit et destiné à un usage NON COMMERCIAL (personnel, pédagogique, associatif, loisir). Sans autorisation écrite d'Oxy Gen Prod., il est interdit de le vendre, le louer, le redistribuer (hors installateur officiel), le modifier ou l'utiliser dans un cadre commercial ou professionnel rémunéré. Le nom et le logo « Daft Mug » restent la propriété d'Oxy Gen Prod.",
    ),
    (
        "3. Règles d'utilisation",
        "Daft Mug est un sampler : vous l'utilisez pour créer de la musique et du son. Ne l'utilisez pas pour porter atteinte aux droits d'autrui.",
    ),
    (
        "4. Limites de responsabilité",
        "Un niveau sonore excessif peut endommager du matériel ou l'audition (réglez toujours votre volume d'écoute avec prudence).",
    ),
    (
        "5. Samples et droits",
        "Vous êtes seul responsable des fichiers audio que vous importez : vous devez détenir les droits nécessaires (licence, autorisation) pour les utiliser, les modifier, les exporter et les distribuer. Daft Mug ne vérifie pas ces droits. Les fonctions de collecte et d'export copient vos fichiers sur votre ordinateur uniquement.",
    ),
];

pub(super) fn terms(ui: &mut Ui, view: &mut View, r: Rect) {
    style::page(ui, r);
    let area = r.shrink2(vec2(24.0, 12.0));
    let back = Rect::from_min_size(area.min + vec2(0.0, 4.0), vec2(120.0, 36.0));
    ui.painter().text(pos2(back.right() + 26.0, back.center().y), Align2::LEFT_CENTER, tr("Terms of Use"), style::strong(22.0), INK);
    if style::button(ui, back, tr("Back"), Look::Glass, None, true).clicked() {
        view.page = Page::Pads;
    }
    let body = area.with_min_y(area.top() + 52.0);
    ui.painter().rect(body, 6.0, style::black(0.25), egui::Stroke::new(1.0, style::white(0.12)), egui::StrokeKind::Inside);
    egui::ScrollArea::vertical().auto_shrink(false).show(&mut ui.new_child(egui::UiBuilder::new().max_rect(body.shrink(14.0))), |ui| {
        for (title, text) in TERMS {
            ui.label(egui::RichText::new(title).font(style::strong(14.0)));
            ui.label(egui::RichText::new(text).font(style::font(14.0)));
            ui.add_space(12.0);
        }
    });
}
