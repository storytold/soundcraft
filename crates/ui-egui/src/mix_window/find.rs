//! Finding strips in the Mix window: a field that keeps the strips whose names match, and Spill, which keeps a
//! folder, VCA or aux strip with the tracks that go into it and the master. Both change only what the Mix window
//! shows: nothing here is saved, undone or heard.

use super::{SoundApp, Tokens, in_mix};
use crate::localization::text;
use egui::{Rect, Ui, vec2};
use serde_json::{Value, json};
use soundcraft_model::{Route, Session, Track, TrackId, TrackKind};

/// The height of the bar over the strips.
const BAR_H: f32 = 28.0;
/// The widest the field and the Spill button's text get.
const FIELD_W: f32 = 210.0;
const SPILL_TEXT_W: f32 = 200.0;
/// The room the count takes; in a bar without it, the count is left out before anything you can click.
const COUNT_W: f32 = 100.0;

/// What the Mix window is narrowed to. Kept with the window, not the session.
#[derive(Default)]
pub(crate) struct MixFind {
    /// Parts of names, split by commas.
    text: String,
    spill: Option<TrackId>,
    /// The field takes the keyboard when it is next drawn.
    focus: bool,
    /// Escape belonged to something else in the last pass, which egui has closed by the time this runs.
    escape_taken: bool,
    /// The session's tracks when last looked at, while strips are left out: a new one is not left out with them.
    known: std::collections::HashSet<TrackId>,
}

impl MixFind {
    fn active(&self) -> bool {
        self.spill.is_some() || !words(&self.text).is_empty()
    }

    /// Shows every strip again.
    pub(crate) fn clear(&mut self) {
        self.text.clear();
        self.spill = None;
    }

    /// Keeps up with the session after a command: a spill ends with its track, before an undo can hand its id to
    /// another, and a track just made is shown, with every other strip when it isn't one of those kept.
    pub(crate) fn follow(&mut self, s: &Session) {
        if self.spill.is_some_and(|id| !s.track(id).is_some_and(spillable)) {
            self.spill = None;
        }
        if !self.active() {
            self.known.clear();
            return;
        }
        if !self.known.is_empty() && s.tracks.iter().any(|t| !self.known.contains(&t.id)) {
            let kept = shown(s, self);
            if s.tracks.iter().any(|t| !self.known.contains(&t.id) && in_mix(s, t) && !kept.contains(&t.id)) {
                self.clear();
            }
        }
        self.known = s.tracks.iter().map(|t| t.id).collect();
    }
}

/// `view.mix_find` and `view.mix_spill`. The palette passes no params: they then act on the field and the selected
/// track, and bring the Mix window up to show it.
pub(crate) fn command(app: &mut SoundApp, id: &str, p: &Value) -> Result<Value, String> {
    if id == "view.mix_find" {
        match p.get("text") {
            None => {
                app.run("window.mix", json!({"value": true}))?;
                app.mix_find.focus = true;
            }
            Some(Value::String(find)) => app.mix_find.text.clone_from(find),
            Some(Value::Null) => app.mix_find.text.clear(),
            Some(_) => return Err("view.mix_find: `text` must be text, or null to stop finding".into()),
        }
        return Ok(json!({"text": app.mix_find.text}));
    }
    if p.get("track").is_some_and(Value::is_null) {
        app.mix_find.spill = None;
        return Ok(json!({"track": null}));
    }
    let named = soundcraft_engine::cmd::track_param(&app.engine, id, p, "track").map_err(|e| e.to_string())?;
    let session = app.engine.session();
    let into = named
        .or_else(|| session.edit.selected_tracks.first().copied())
        .ok_or("view.mix_spill: pass `track`, or select a folder, VCA or aux track")?;
    if !session.track(into).is_some_and(spillable) {
        return Err("view.mix_spill: only a folder, VCA or aux track has tracks going into it".into());
    }
    if named.is_none() {
        app.run("window.mix", json!({"value": true}))?;
    }
    app.mix_find.spill = Some(into);
    Ok(json!({"track": into.0}))
}

fn words(find: &str) -> Vec<String> {
    find.split(',').map(|w| w.trim().to_lowercase()).filter(|w| !w.is_empty()).collect()
}

/// Whether other tracks can go into this one, so it can be spilled.
fn spillable(t: &Track) -> bool {
    t.is_folder() || matches!(t.kind, TrackKind::Vca | TrackKind::Aux)
}

/// The tracks that go into `into`: everything inside a folder, however deep, the tracks a VCA controls, through
/// other VCAs too, and the tracks whose output or a send feeds the bus an aux or folder reads.
fn sources(s: &Session, into: &Track) -> std::collections::HashSet<TrackId> {
    let mut found = std::collections::HashSet::from([into.id]);
    let mut todo = vec![into.id];
    while let Some(id) = todo.pop() {
        // A VCA in a folder may control tracks outside it: those don't go into the folder.
        let held = |t: &&Track| t.folder == Some(id) || (!into.is_folder() && t.mixer.vca == Some(id.0));
        for t in s.tracks.iter().filter(held) {
            if found.insert(t.id) {
                todo.push(t.id);
            }
        }
    }
    if soundcraft_mix::reads_bus(into)
        && let Route::Bus(bus) = into.mixer.input
    {
        let feeds = |t: &&Track| {
            let sends = t.mixer.sends.iter().flatten().map(|send| &send.target);
            std::iter::once(&t.mixer.output).chain(sends).any(|to| *to == Route::Bus(bus))
        };
        found.extend(s.tracks.iter().filter(feeds).map(|t| t.id));
    }
    found
}

/// The strips the Mix window shows, in track order. Narrowed, that takes in members of closed folders, so a drum
/// folder can stay closed while its kick is found, but never a hidden track.
pub(super) fn shown(s: &Session, find: &MixFind) -> Vec<TrackId> {
    if !find.active() {
        return s.tracks.iter().filter(|t| in_mix(s, t)).map(|t| t.id).collect();
    }
    let words = words(&find.text);
    let inside = find.spill.and_then(|id| s.track(id)).map(|into| sources(s, into));
    let named = |t: &Track| {
        let name = t.name.to_lowercase();
        words.is_empty() || words.iter().any(|w| name.contains(w))
    };
    let spilled = |t: &Track| inside.as_ref().is_none_or(|ids| ids.contains(&t.id) || t.kind == TrackKind::Master);
    s.tracks.iter().filter(|t| t.kind != TrackKind::Video && !t.hidden && named(t) && spilled(t)).map(|t| t.id).collect()
}

/// What a spill of `t` shows, for its button.
fn spill_name(t: &Track) -> String {
    if t.is_folder() {
        crate::localized_format!("In {}", t.name)
    } else if t.kind == TrackKind::Vca {
        crate::localized_format!("On {}", t.name)
    } else {
        crate::localized_format!("Feeding {}", t.name)
    }
}

/// The bar over the strips: the field, the spill's button and, while strips are left out, how many are shown.
/// Returns the strips to draw.
pub(super) fn bar(app: &mut SoundApp, ui: &mut Ui) -> Vec<TrackId> {
    let t = Tokens::current();
    let session = app.engine.session_arc();
    app.mix_find.follow(&session);
    // Scroll Into View asks for one strip: one left out is shown by showing them all.
    if app.mix_find.active()
        && let Some(id) = app.mix_scroll_into_view
        && !shown(&session, &app.mix_find).contains(&id)
        && session.track(id).is_some_and(|track| in_mix(&session, track))
    {
        app.mix_find.clear();
    }
    let field_id = egui::Id::unique("mix_find");
    if app.mix_find.active() && !app.mix_find.escape_taken && crate::framework::escape_pressed(ui.ctx()) {
        app.mix_find.clear();
        ui.memory_mut(|m| m.surrender_focus(field_id));
    }

    let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), BAR_H), egui::Sense::hover());
    ui.painter().rect_filled(bar, 0.0, t.toolbar_bg);
    ui.painter().hline(bar.x_range(), bar.max.y - 0.5, egui::Stroke::new(1.0, t.border));
    let inner = Rect::from_min_max(bar.min + vec2(6.0, 3.0), bar.max - vec2(6.0, 4.0));
    let layout = egui::Layout::left_to_right(egui::Align::Center);
    // A child of its own, so it doesn't move the strips up under the bar.
    let ids = {
        let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(layout));
        ui.set_clip_rect(ui.clip_rect().intersect(bar));
        ui.spacing_mut().item_spacing.x = 8.0;
        let hint = text("🔍 Find strips");
        let width = FIELD_W.min(ui.available_width() * 0.4);
        let show_all = text("Show All");
        let font = egui::TextStyle::Button.resolve(ui.style());
        let show_all_w = ui.painter().layout_no_wrap(show_all.to_owned(), font, t.text).size().x + 2.0 * ui.spacing().button_padding.x;
        let field = ui.add(egui::TextEdit::singleline(&mut app.mix_find.text).id(field_id).hint_text(hint).desired_width(width));
        // Its edge, bolder while it has the keyboard or keeps strips out: the theme's fields have none.
        let (width, colour) = if field.has_focus() || !words(&app.mix_find.text).is_empty() { (1.5, t.accent) } else { (1.0, t.text_dim) };
        ui.painter().rect_stroke(field.rect, 3.0, egui::Stroke::new(width, colour), egui::StrokeKind::Inside);
        let field = crate::widgets::named_text_field(field, hint.strip_prefix('🔍').unwrap_or(hint).trim_start());
        // Not under the palette that asked for it, which gives the focus back as it closes.
        if app.mix_find.focus && !crate::framework::overlay_open(app, ui.ctx()) {
            app.mix_find.focus = false;
            field.request_focus();
        }
        if let Some(into) = app.mix_find.spill.and_then(|id| session.track(id)) {
            let name = spill_name(into);
            let ink = t.text_on(t.accent);
            let room = ui.available_width() - show_all_w - 2.0 * ui.spacing().button_padding.x - 40.0;
            let fitted = crate::name_fit::fit_to(ui.painter(), &name, &crate::theme::bold(12.0), room.clamp(0.0, SPILL_TEXT_W));
            let label = egui::RichText::new(format!("{fitted}  ×")).font(crate::theme::bold(12.0)).color(ink);
            let button = ui.add(egui::Button::new(label).fill(t.accent));
            button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, crate::localized_format!("{}, stop spilling", name)));
            if button.on_hover_text(text("Show the other strips again")).clicked() {
                app.mix_find.spill = None;
            }
        }
        // After the field, so a letter typed this pass counts.
        let ids = shown(&session, &app.mix_find);
        if app.mix_find.active() {
            let all = session.tracks.iter().filter(|track| track.kind != TrackKind::Video && !track.hidden).count();
            let count = crate::localized_format!("{shown} of {all} strips", shown = ids.len(), all = all);
            if field.changed() {
                app.ui.announcement.clone_from(&count);
                app.ui.announcements += 1;
            }
            if ui.available_width() > COUNT_W + show_all_w + 16.0 {
                ui.label(egui::RichText::new(count).color(t.text_dim));
            }
            if ui.button(show_all).on_hover_text(text("Show every strip (Esc)")).clicked() {
                app.mix_find.clear();
            }
        }
        ids
    };
    let ctx = ui.ctx();
    let other_field = ctx.text_edit_focused() && ctx.memory(egui::Memory::focused) != Some(field_id);
    app.mix_find.escape_taken = other_field
        || crate::framework::overlay_open(app, ctx)
        || ctx.input(|i| i.pointer.any_down())
        || app.ui.send_window.is_some()
        || app.ui.output_window.is_some()
        || (app.ui.show_plugin_slot && app.plugin_slot.item_focused)
        || (app.ui.show_plugin_browser && app.plugin_browser.line_focused);
    ids
}

/// The Spill item at the top of a strip's name menu, on the strips other tracks can go into.
pub(super) fn spill_item(app: &mut SoundApp, ui: &mut Ui, id: TrackId) {
    if !app.engine.session().track(id).is_some_and(spillable) {
        return;
    }
    let on = app.mix_find.spill == Some(id);
    let label = text(if on { "Stop Spilling" } else { "Spill" });
    if ui.button(label).on_hover_text(text("Show only this strip, the tracks that go into it and the master")).clicked() {
        app.mix_find.spill = (!on).then_some(id);
        ui.close();
    }
    ui.separator();
}
