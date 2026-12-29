//! How many rows the inserts, sends and I/O sections of the mixer show. The bottom edge of a section is dragged, a click on its
//! title folds it to that title, and the room it gives up goes to the faders. A section is as tall on every strip, so that the
//! faders stay level.

use super::{SoundApp, StripCtx, inset};
use crate::UiState;
use crate::localization::text;
use crate::theme::Tokens;
use crate::widgets::icon_button;
use egui::{CursorIcon, Rect, Sense, Ui, pos2, vec2};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// A section's title.
pub(super) const TITLE_H: f32 = 16.0;
/// How far around a section's bottom edge it is taken hold of.
const EDGE: f32 = 4.0;

/// How many insert slots a track has, and how many sends.
pub(super) const SLOTS: usize = 10;
const _: () = assert!(soundcraft_model::INSERT_SLOTS == SLOTS && soundcraft_model::SEND_SLOTS == SLOTS);

/// The sections with a number of rows of their own, and how many they have.
const SECTIONS: [(&str, usize); 3] = [("inserts", SLOTS), ("sends", SLOTS), ("io", 3)];

/// How many slots a section of inserts or sends shows by itself, when no track uses more.
const AT_FIRST: usize = 5;

/// The rows of the sections that were given a number of them.
pub type Rows = BTreeMap<String, usize>;

fn most(key: &str) -> Option<usize> {
    SECTIONS.iter().find(|(k, _)| *k == key).map(|(_, n)| *n)
}

/// How many rows the section `key` shows: as many as it was given, or, by itself, those in use on any track and some free.
pub(super) fn shown(app: &SoundApp, key: &str) -> usize {
    rows_of(&app.ui, key)
}

fn rows_of(ui: &UiState, key: &str) -> usize {
    let most = most(key).unwrap_or(AT_FIRST);
    let by_itself = match key {
        "inserts" => ui.mix_rows_used[0].max(AT_FIRST),
        "sends" => ui.mix_rows_used[1].max(AT_FIRST),
        _ => most,
    };
    ui.mix_rows.get(key).copied().unwrap_or(by_itself).min(most)
}

/// Finds how many slots the tracks use, once for all the strips of a pass.
pub(super) fn note_used(app: &mut SoundApp) {
    let mut used = [0; 2];
    for track in &app.engine.session().tracks {
        let last = |in_use: Option<usize>| in_use.map_or(0, |k| k + 1);
        used[0] = last(track.mixer.inserts.iter().rposition(Option::is_some)).max(used[0]);
        used[1] = last(track.mixer.sends.iter().rposition(Option::is_some)).max(used[1]);
    }
    app.ui.mix_rows_used = used;
}

/// Makes room for the slot `slot` of the section `key`, where something was just put. A section folded to its title stays so.
pub(crate) fn reveal(ui: &mut UiState, key: &str, slot: usize) {
    if ui.mix_rows.get(key).is_some_and(|rows| *rows > 0 && *rows <= slot) {
        ui.mix_rows.insert(key.into(), slot + 1);
    }
}

/// The section `name` stands for: the inserts and the sends were two sections each.
pub(crate) fn section_id(name: &str) -> &str {
    match name {
        "inserts_ae" | "inserts_fj" => "inserts",
        "sends_ae" | "sends_fj" => "sends",
        name => name,
    }
}

/// Brings what was saved with two sections of inserts and two of sends to one of each.
pub(crate) fn settle(ui: &mut UiState) {
    if ui.mix_views.iter().any(|v| section_id(v) != v) {
        let mut views: Vec<String> = Vec::new();
        for v in ui.mix_views.iter().map(|v| section_id(v)) {
            if !views.iter().any(|seen| seen == v) {
                views.push(v.to_owned());
            }
        }
        ui.mix_views = views;
    }
    ui.mix_rows.retain(|key, _| section_id(key) == key);
}

/// Whether every section shows only its title.
fn all_folded(app: &SoundApp) -> bool {
    SECTIONS.iter().all(|(key, _)| shown(app, key) == 0)
}

fn set(app: &mut SoundApp, key: &str, rows: usize) {
    let Some(most) = most(key) else { return };
    if rows == usize::MAX {
        app.ui.mix_rows.remove(key);
    } else {
        app.ui.mix_rows.insert(key.into(), rows.min(most));
    }
}

/// `view.mix_rows`: `{section, rows}` sizes one section, `{rows}` all of them. Without `rows` they fold to their titles, or
/// open again as they are by themselves.
pub(crate) fn command(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    let section = p.get("section").and_then(Value::as_str).map(section_id);
    if let Some(s) = section
        && most(s).is_none()
    {
        return Err(format!("unknown mixer section `{s}`"));
    }
    let folded = section.map_or_else(|| all_folded(app), |s| shown(app, s) == 0);
    let rows = match p.get("rows") {
        None => {
            if folded {
                usize::MAX
            } else {
                0
            }
        }
        Some(n) => n.as_u64().and_then(|n| usize::try_from(n).ok()).ok_or("`rows` must be a whole number")?,
    };
    for (key, _) in SECTIONS.iter().filter(|(key, _)| section.is_none_or(|s| s == *key)) {
        set(app, key, rows);
    }
    let now: serde_json::Map<String, Value> = SECTIONS.iter().map(|(key, _)| ((*key).to_owned(), json!(shown(app, key)))).collect();
    Ok(json!({"rows": now}))
}

/// The button over the strips that gives the faders all the room, and gives it back.
pub(super) fn button(app: &mut SoundApp, ui: &mut Ui, size: egui::Vec2) {
    let folded = all_folded(app);
    let tip = if folded { "Shows inserts, sends and I/O again" } else { "Tall faders: inserts, sends and I/O fold to their titles" };
    if icon_button(ui, size, "tall_faders", folded, tip).clicked() {
        let _ = app.run("view.mix_rows", json!({}));
    }
}

/// The panel of the section `key` at `y`, `heights` being those of its rows from the first; the title and the bottom edge size
/// it. `hidden` tells whether the row of that index, folded away, is in use on this strip: a mark beside the title says so.
pub(super) fn section(
    app: &mut SoundApp,
    ui: &mut Ui,
    cx: &StripCtx<'_>,
    key: &str,
    y: f32,
    heights: &[f32],
    hidden: impl Fn(usize) -> bool,
) -> Rect {
    let t = Tokens::current();
    let rows = shown(app, key).min(heights.len());
    let tall = |n: usize| TITLE_H + heights.iter().take(n).sum::<f32>();
    let sec = Rect::from_min_size(pos2(cx.x0, y), vec2(cx.inner_w, tall(rows)));
    inset(ui.painter(), sec, t.strip_section);
    // Both by pointer alone: the button over the strips and the command are there for the keyboard.
    let title = Rect::from_min_size(sec.min, vec2(sec.width(), TITLE_H - 3.0));
    let head = ui.interact(title, ui.scope_id().with(("mix_rows_title", key, cx.id.0)), Sense::CLICK);
    let used = (rows..heights.len()).filter(|k| hidden(*k)).count();
    if used > 0 {
        ui.painter().circle_filled(pos2(sec.max.x - 6.0, sec.min.y + 7.0), 2.5, t.accent);
    }
    let head = if used > 0 {
        head.on_hover_text(crate::localized_format!("{n} in use here and not shown. Click: show them", n = used))
    } else {
        head.on_hover_text(text("Click: fold or unfold. Drag the bottom edge to size"))
    };
    if head.clicked() {
        set(app, key, if rows > 0 && used == 0 { 0 } else { usize::MAX });
    }
    let edge = Rect::from_min_max(pos2(sec.min.x, sec.max.y - 1.0), pos2(sec.max.x, sec.max.y + EDGE));
    let grip = ui
        .interact(edge, ui.scope_id().with(("mix_rows_edge", key, cx.id.0)), Sense::CLICK | Sense::DRAG)
        .on_hover_cursor(CursorIcon::ResizeVertical);
    if grip.hovered() || grip.dragged() {
        ui.painter().hline(sec.x_range(), sec.max.y, egui::Stroke::new(2.0, t.accent));
    }
    if grip.double_clicked() {
        set(app, key, usize::MAX);
    } else if grip.dragged()
        && let Some(at) = grip.interact_pointer_pos()
    {
        // The number of rows whose foot is nearest the pointer.
        let off = |n: usize| (tall(n) - (at.y - sec.min.y)).abs();
        let to = (0..=heights.len()).min_by(|a, b| off(*a).total_cmp(&off(*b))).unwrap_or(rows);
        if to != rows {
            set(app, key, to);
            ui.ctx().request_repaint();
        }
    }
    sec
}
