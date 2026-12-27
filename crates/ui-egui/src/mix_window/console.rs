//! Console Color on a mixer strip: a switch and a Dry/Wet knob for the saturation of an analogue console. Alt reaches all the
//! tracks, Alt+Shift the selected ones, as on the insert slots.

use super::modifiers::{ALL_TRACKS, SELECTED_TRACKS};
use super::sends::{Readout, editable_readout};
use super::{StripCtx, section_label};
use crate::SoundApp;
use crate::localization::text;
use crate::theme::Tokens;
use crate::widgets::{amount_knob, icon_button, inset};
use egui::{Align2, Rect, Ui, pos2, vec2};
use serde_json::{Value, json};
use soundcraft_engine::cmd::console_color::of;
use soundcraft_model::{Session, TrackId};

const HEIGHT: f32 = 62.0;
const KNOB: f32 = 34.0;
/// The amount it starts with, and goes back to with a double-click, in per cent.
const START: f32 = 50.0;

/// Which tracks a gesture on `id`'s strip reaches with these keys held.
fn reached(s: &Session, id: TrackId, keys: egui::Modifiers) -> Vec<TrackId> {
    let others = |of: &mut dyn Iterator<Item = TrackId>| std::iter::once(id).chain(of.filter(|t| *t != id)).collect();
    if ALL_TRACKS.held(keys) {
        others(&mut s.tracks.iter().filter(|t| t.kind.is_audio_path()).map(|t| t.id))
    } else if SELECTED_TRACKS.held(keys) {
        others(&mut s.edit.selected_tracks.iter().copied())
    } else {
        vec![id]
    }
}

fn set(app: &mut SoundApp, tracks: &[TrackId], mut change: Value, id: TrackId) {
    change["tracks"] = json!(tracks);
    let done = if change.get("amount").is_some() {
        // A turn of the knob is one undo step.
        app.engine.execute_merged("mix.console_color", &change, &format!("console_color:{}", id.0)).map(drop).map_err(|e| e.to_string())
    } else {
        app.run("mix.console_color", change).map(drop)
    };
    if let Err(why) = done {
        app.ui.say(crate::localization::error_text(&why));
    }
}

/// Reads "35", "35 %" or "0.35 %".
fn parse_percent(typed: &str) -> Option<f32> {
    let v: f32 = typed.trim().trim_end_matches('%').trim().replace(',', ".").parse().ok()?;
    v.is_finite().then(|| v.clamp(0.0, 100.0))
}

/// The section, where the mixer shows it; every strip keeps its height, so that the faders stay level.
pub(super) fn section(app: &mut SoundApp, ui: &mut Ui, cx: &StripCtx<'_>, y: f32) -> f32 {
    if !cx.shows("console") {
        return y;
    }
    let StripCtx { track, id, x0, inner_w, narrow, .. } = *cx;
    if !track.kind.is_audio_path() {
        return y + HEIGHT + 4.0;
    }
    let t = Tokens::current();
    let has = of(track);
    let (on, amount) = has.map_or((false, 0.0), |c| (c.on, c.amount));
    let keys = ui.input(|i| i.modifiers);
    section_label(ui, Rect::from_min_size(pos2(x0, y), vec2(inner_w, 14.0)), "COLOR DRIVE", narrow);
    let middle = x0 + inner_w * 0.5 + if narrow { 9.0 } else { 0.0 };

    let switch = Rect::from_min_size(pos2(x0 + 1.0, y + 15.0), vec2(17.0, 17.0));
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(switch));
    let name = crate::localized_format!("Console Color for {}", track.name);
    if icon_button(&mut c, switch.size(), "power", on, &name).clicked() {
        let tracks = reached(app.engine.session(), id, keys);
        set(app, &tracks, json!({"on": !on}), id);
    }

    let knob = Rect::from_center_size(pos2(middle, y + 15.0 + KNOB * 0.5), vec2(KNOB, KNOB));
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(knob));
    let mut v = amount / 100.0;
    let resp = amount_knob(&mut c, KNOB, &mut v, START / 100.0, on, &crate::localized_format!("{} color amount", track.name));
    // A press begins another undo step.
    let merge = format!("console_color:{}", id.0);
    if (resp.drag_started() || resp.double_clicked()) && app.engine.merge_key() == Some(merge.as_str()) {
        app.engine.end_merge();
    }
    if (v * 100.0 - amount).abs() > 1e-3 {
        let tracks = reached(app.engine.session(), id, keys);
        set(app, &tracks, json!({"amount": v * 100.0}), id);
    }
    let resp = resp
        .on_hover_text(text("Console saturation, from Dry (0 %) to Wet (100 %): drag, Ctrl for fine; Alt: all tracks, Alt+Shift: selected tracks"));
    resp.context_menu(|ui| menu(app, ui, id, on, amount));

    if !narrow {
        for (word, x, side) in [("Dry", knob.min.x - 2.0, Align2::RIGHT_BOTTOM), ("Wet", knob.max.x + 2.0, Align2::LEFT_BOTTOM)] {
            ui.painter().text(pos2(x, knob.max.y), side, text(word), egui::FontId::proportional(9.0), t.text_dim);
        }
    }
    let shown = Rect::from_center_size(pos2(middle, y + 56.0), vec2(42.0_f32.min(inner_w - 20.0), 13.0));
    inset(ui.painter(), shown, t.counter_bg);
    let (_, typed) = editable_readout(
        ui,
        shown,
        ui.scope_id().with(("console-amount", id.0)),
        Readout {
            name: &crate::localized_format!("{} color amount", track.name),
            display: &format!("{amount:.0} %"),
            edit_initial: &format!("{amount:.0}"),
            parse: parse_percent,
            reset: START,
        },
    );
    if let Some(v) = typed {
        set(app, &[id], json!({"amount": v}), id);
    }
    y + HEIGHT + 4.0
}

fn menu(app: &mut SoundApp, ui: &mut Ui, id: TrackId, on: bool, amount: f32) {
    let s = app.engine.session();
    let selected = reached(s, id, egui::Modifiers { alt: true, shift: true, ..Default::default() });
    let all = reached(s, id, egui::Modifiers::ALT);
    let slot = s.track(id).and_then(of).map(|c| c.slot);
    for (label, tracks) in [("Same on Selected Tracks", selected), ("Same on All Tracks", all)] {
        if ui.add_enabled(tracks.len() > 1, egui::Button::new(text(label))).clicked() {
            // One step of its own.
            app.engine.end_merge();
            let change = if slot.is_some() { json!({"amount": amount, "on": on}) } else { json!({"on": false}) };
            set(app, &tracks, change, id);
            app.engine.end_merge();
        }
    }
    ui.separator();
    if ui.add_enabled(slot.is_some(), egui::Button::new(text("Drive and Harmonics..."))).clicked() {
        let _ = app.run("window.plugin", json!({"track": id.0, "slot": slot}));
    }
    if ui.add_enabled(slot.is_some(), egui::Button::new(text("Remove Console Color"))).clicked() {
        let _ = app.run("mix.console_color", json!({"track": id.0, "remove": true}));
    }
}

#[cfg(test)]
mod tests {
    use super::parse_percent;

    #[test]
    fn an_amount_is_typed_with_or_without_its_sign() {
        assert_eq!(
            [parse_percent("35"), parse_percent(" 35,5 % "), parse_percent("400"), parse_percent("x")],
            [Some(35.0), Some(35.5), Some(100.0), None]
        );
    }
}
