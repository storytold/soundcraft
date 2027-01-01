//! The notice under a slot that says why a drop onto it, or a move from its menu, was refused:
//! under the slot dropped on, or under the slot whose menu it is (the one moved to may be in the
//! hidden section). The Mix window has no status line, so this is where the reason shows. It is an alert in a live region,
//! so a screen reader says it; a click anywhere, or a few seconds, takes it away.

use super::{Stroke, Tokens, Ui};
use crate::controls::EditorUi as _;
use egui::Rect;

/// How long a notice stays up, unless a click dismisses it first.
const NOTICE_SECONDS: f64 = 6.0;

#[derive(Clone)]
struct Refusal {
    at: egui::Id,
    why: String,
    until: f64,
}

fn notice_id() -> egui::Id {
    egui::Id::unique("drop_refusal")
}

/// What a refusal from the engine says, for the notice or under a form's rows: the reason without the
/// command's name, which means nothing to someone dragging or typing, in the interface language. The engine's messages
/// are English, `bad parameters for `id`: reason`, so the split doesn't depend on the language.
/// The refusals the interface makes itself are in the interface catalogue, not the error one.
pub(crate) fn reason(engine_error: &str) -> String {
    let why = engine_error.split_once("`: ").map_or(engine_error, |(_, reason)| reason);
    let ui_text = crate::localization::text(why);
    if ui_text != why { ui_text.to_string() } else { crate::localization::error_text(why) }
}

/// Puts up the notice of a refused move onto the slot `at`, replacing any other. `why` is shown
/// as given: already translated.
pub(super) fn refuse(ui: &Ui, at: egui::Id, why: String) {
    let until = ui.input(|i| i.time) + NOTICE_SECONDS;
    ui.ctx().data_mut(|d| d.insert_temp(notice_id(), Refusal { at, why, until }));
}

/// Shows the notice for the slot `at`, drawn at `r`, if it has one.
pub(super) fn show(ui: &Ui, r: Rect, at: egui::Id) {
    let ctx = ui.ctx();
    let Some(refusal) = ctx.data(|d| d.get_temp::<Refusal>(notice_id())).filter(|n| n.at == at) else { return };
    let (now, clicked) = ui.input(|i| (i.time, i.pointer.any_pressed()));
    if now > refusal.until || clicked {
        ctx.data_mut(|d| d.remove::<Refusal>(notice_id()));
        return;
    }
    ctx.request_repaint_after(std::time::Duration::from_secs_f64(refusal.until - now));
    let t = Tokens::current();
    egui::Area::new(notice_id()).order(egui::Order::Tooltip).fixed_pos(r.left_bottom() + egui::vec2(0.0, 2.0)).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).stroke(Stroke::new(1.5, t.mute)).show(ui, |ui| {
            ui.set_max_width(260.0);
            let label = ui.caption(egui::RichText::new(&refusal.why).color(t.text));
            ctx.accesskit_node_builder(label.id, |node| {
                node.set_role(egui::accesskit::Role::Alert);
                node.set_label(refusal.why.clone());
                node.set_live(egui::accesskit::Live::Assertive);
            });
        });
    });
}
