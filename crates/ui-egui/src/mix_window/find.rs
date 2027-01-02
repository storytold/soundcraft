//! Finding strips in the Mix window: a field that keeps the strips whose names match, and Spill, which keeps a
//! folder, VCA or aux strip with the tracks that go into it and the master. Both change only what the Mix window
//! shows: nothing here is saved, undone or heard.

use super::{SoundApp, Tokens, in_mix};
use crate::controls::EditorUi as _;
use crate::localization::text;
use egui::{Rect, Ui, vec2};
use serde_json::{Value, json};
use soundcraft_model::{Route, Session, Track, TrackId, TrackKind};

/// The heading's buttons, the room between them, and the least a spill's button takes beside the field.
const BUTTON: egui::Vec2 = vec2(18.0, 18.0);
const GAP: f32 = 3.0;
const CHIP_W: f32 = 48.0;

/// What the Mix window is narrowed to. Kept with the window, not the session.
#[derive(Default)]
pub(crate) struct MixFind {
    /// Parts of names, split by commas.
    text: String,
    spill: Option<TrackId>,
    /// The field is there though nothing is typed in it.
    open: bool,
    /// The panel with the field must come up.
    pub(crate) reveal: bool,
    /// That panel was behind another tab, in a collapsed column or closed when the dock was last drawn.
    pub(crate) out_of_sight: bool,
    /// The field takes the keyboard when it is next drawn.
    focus: bool,
    /// Escape belonged to something else in the last pass, which egui has closed by the time this runs.
    escape_taken: bool,
    /// The count last announced, while strips are left out.
    said: Option<String>,
    /// The session's tracks when last looked at, while strips are left out: a new one is not left out with them.
    known: Option<std::collections::HashSet<TrackId>>,
}

impl MixFind {
    fn active(&self) -> bool {
        self.spill.is_some() || !words(&self.text).is_empty()
    }

    /// Whether the TRACKS heading shows the field or a spill in place of its words.
    pub(crate) fn in_use(&self) -> bool {
        self.active() || self.open
    }

    /// Shows every strip again.
    pub(crate) fn clear(&mut self) {
        self.close_field();
        self.spill = None;
    }

    fn close_field(&mut self) {
        self.text.clear();
        (self.open, self.focus) = (false, false);
    }

    /// Keeps up with the session after a command: a spill ends with its track, before an undo can hand its id to
    /// another, and a track just made is shown, with every other strip when it isn't one of those kept.
    pub(crate) fn follow(&mut self, s: &Session) {
        if self.spill.is_some_and(|id| !s.track(id).is_some_and(spillable)) {
            self.spill = None;
        }
        if !self.active() {
            self.known = None;
            return;
        }
        if let Some(known) = self.known.take()
            && s.tracks.iter().any(|t| !known.contains(&t.id))
        {
            let kept = shown(s, self);
            if s.tracks.iter().any(|t| !known.contains(&t.id) && in_mix(s, t) && !kept.contains(&t.id)) {
                self.clear();
            }
        }
        self.known = Some(s.tracks.iter().map(|t| t.id).collect());
    }
}

/// `view.mix_find` and `view.mix_spill`. The palette passes no params: they then act on the field and the selected
/// track, and bring the Mix window up to show it.
pub(crate) fn command(app: &mut SoundApp, id: &str, p: &Value) -> Result<Value, String> {
    if id == "view.mix_find" {
        match p.get("text") {
            None => {
                app.run("window.mix", json!({"value": true}))?;
                (app.mix_find.open, app.mix_find.focus) = (true, true);
                reveal(app);
            }
            Some(Value::String(find)) => {
                app.mix_find.text.clone_from(find);
                // Once there the field stays while it is emptied to type something else.
                app.mix_find.open = !find.is_empty();
                if app.mix_find.open {
                    reveal(app);
                }
                app.mix_find.follow(app.engine.session());
            }
            Some(Value::Null) => app.mix_find.close_field(),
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
    reveal(app);
    app.mix_find.follow(app.engine.session());
    Ok(json!({"track": into.0}))
}

/// Brings up the Tracks panel, whose heading says what the Mix window is narrowed to.
fn reveal(app: &mut SoundApp) {
    app.ui.show_tracks_list = true;
    app.mix_find.reveal = true;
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
    if soundcraft_mix::reads_bus(into)
        && let Route::Instrument { track, .. } = into.mixer.input
    {
        found.insert(track);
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
    s.tracks
        .iter()
        .filter(|t| !matches!(t.kind, TrackKind::Video | TrackKind::BasicFolder) && !t.hidden && named(t) && spilled(t))
        .map(|t| t.id)
        .collect()
}

/// Those of `tracks` that a strip's name menu acts on along with it: with strips left out, only the ones
/// shown, as nothing on screen says that others are selected.
pub(super) fn in_reach(s: &Session, find: &MixFind, mut tracks: Vec<TrackId>) -> Vec<TrackId> {
    if find.active() {
        let shown = shown(s, find);
        tracks.retain(|t| shown.contains(t));
    }
    tracks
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

/// Settles what the Mix window is narrowed to before its strips are drawn, and returns those.
pub(super) fn update(app: &mut SoundApp, ctx: &egui::Context) -> Vec<TrackId> {
    let session = app.engine.session_arc();
    app.mix_find.follow(&session);
    // Scroll Into View asks for one strip: one left out is shown by showing them all.
    let asked = app.mix_scroll_into_view.filter(|id| session.track(*id).is_some_and(|track| in_mix(&session, track)));
    let left_out = asked.is_some_and(|id| !shown(&session, &app.mix_find).contains(&id));
    // Closing the panel that says strips are left out, or putting another tab over it, brings them back.
    let unseen = (!app.ui.show_tracks_list || app.mix_find.out_of_sight) && !app.mix_find.reveal;
    let escaped = !app.mix_find.escape_taken && crate::framework::escape_pressed(ctx);
    if app.mix_find.in_use() && (left_out || unseen || escaped) {
        app.mix_find.clear();
        ctx.memory_mut(|m| m.surrender_focus(field_id()));
        // The heading may have been drawn already in this pass.
        ctx.request_repaint();
    }
    let other_field = ctx.text_edit_focused() && ctx.memory(egui::Memory::focused) != Some(field_id());
    app.mix_find.escape_taken = other_field
        || crate::framework::overlay_open(app, ctx)
        || ctx.input(|i| i.pointer.any_down())
        // Drawn over the main window: a Mix window of its own has its own Escape.
        || (ctx.viewport_id() == egui::ViewportId::ROOT && (app.ui.send_window.is_some() || app.ui.output_window.is_some()))
        || (app.ui.show_plugin_slot && app.plugin_slot.item_focused)
        || (app.ui.show_plugin_browser && app.plugin_browser.line_focused);
    let ids = shown(&session, &app.mix_find);
    say(app, ctx, &session, ids.len());
    ids
}

/// "2 of 8 strips".
fn count(s: &Session, shown: usize) -> String {
    let all = s.tracks.iter().filter(|track| track.kind != TrackKind::Video && !track.hidden).count();
    crate::localized_format!("{shown} of {all} strips", shown = shown, all = all)
}

/// Tells a screen reader how many strips are left when that changes, and when they are all back.
fn say(app: &mut SoundApp, ctx: &egui::Context, s: &Session, shown: usize) {
    let now = app.mix_find.active().then(|| count(s, shown));
    if now != app.mix_find.said {
        let line = now.as_deref().unwrap_or(text("Every strip is shown"));
        craft_ui::runtime::access::announce(ctx, line, craft_ui::runtime::access::Politeness::Polite);
        app.mix_find.said = now;
    }
}

fn field_id() -> egui::Id {
    egui::Id::unique("mix_find")
}

/// The controls in the Mix window's TRACKS heading, in `room`: a magnifier that turns the heading into the field,
/// and what is spilled.
pub(crate) fn heading(app: &mut SoundApp, ui: &mut Ui, room: Rect) {
    (app.mix_find.reveal, app.mix_find.out_of_sight) = (false, false);
    let session = app.engine.session_arc();
    let spilled = app.mix_find.spill.and_then(|id| session.track(id));
    let finding = app.mix_find.open || !app.mix_find.text.is_empty();
    let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(room).layout(egui::Layout::right_to_left(egui::Align::Center)));
    ui.set_clip_rect(ui.clip_rect().intersect(room));
    let spacing = ui.spacing_mut();
    (spacing.item_spacing.x, spacing.interact_size.y, spacing.button_padding) = (GAP, BUTTON.y, vec2(5.0, 0.0));
    if finding {
        let end = crate::widgets::icon_button(ui, BUTTON, "close", false, "Stop finding strips");
        let chip = if spilled.is_some() { CHIP_W + GAP } else { 0.0 };
        field(app, ui, &session, ui.available_width() - chip);
        if end.clicked() {
            app.mix_find.close_field();
        }
    } else if crate::widgets::icon_button(ui, BUTTON, "search", false, "Find strips").clicked() {
        (app.mix_find.open, app.mix_find.focus) = (true, true);
        // From a flyout: its column opens, as a panel only in icons counts as out of sight.
        reveal(app);
        ui.ctx().request_repaint();
    }
    if let Some(into) = spilled {
        // Beside the field there is only room for the strip's own name.
        let name = spill_name(into);
        spill_chip(app, ui, &name, if finding { &into.name } else { &name });
    }
}

fn field(app: &mut SoundApp, ui: &mut Ui, session: &Session, width: f32) {
    let t = Tokens::current();
    let hint = text("Find strips");
    let edit =
        egui::TextEdit::singleline(&mut app.mix_find.text).id(field_id()).hint_text(hint).font(crate::theme::regular(11.5)).margin(vec2(4.0, 1.0));
    let field = ui.add_sized(vec2(width, BUTTON.y), edit);
    // Its edge, bolder while it has the keyboard or keeps strips out: the theme's fields have none.
    let (width, colour) = if field.has_focus() || app.mix_find.active() { (1.5, t.accent) } else { (1.0, t.text_dim) };
    ui.painter().rect_stroke(field.rect, 3.0, egui::Stroke::new(width, colour), egui::StrokeKind::Inside);
    let field = crate::widgets::named_text_field(field, hint);
    // Not under the palette that asked for it, which gives the focus back as it closes.
    if app.mix_find.focus && !crate::framework::overlay_open(app, ui.ctx()) {
        app.mix_find.focus = false;
        field.request_focus();
    } else if field.lost_focus() && app.mix_find.text.is_empty() {
        app.mix_find.open = false;
    }
    let count = count(session, shown(session, &app.mix_find).len());
    if field.changed() {
        // The strips may have been drawn already in this pass.
        ui.ctx().request_repaint();
    }
    field.on_hover_text(format!("{count}\n{}", text("Part of a name, or several with commas between. Esc shows every strip.")));
}

/// The button that ends the spill, in the room left: `label` is what it shows and is called, `name` what its hover
/// text says in full.
fn spill_chip(app: &mut SoundApp, ui: &mut Ui, name: &str, label: &str) {
    let t = Tokens::current();
    let font = crate::theme::bold(11.5);
    // A tight one: beside the field every letter counts.
    let padding = std::mem::replace(&mut ui.spacing_mut().button_padding.x, 3.0);
    let cross = ui.painter().layout_no_wrap(" ×".into(), font.clone(), t.accent).size().x.ceil();
    let room = ui.available_width() - 2.0 * ui.spacing().button_padding.x - cross;
    let fitted = crate::name_fit::fit_to(ui.painter(), label, &font, room.max(0.0));
    let shown = egui::RichText::new(format!("{fitted} ×")).font(font).color(t.text_on(t.accent));
    let button = ui.add_sized(vec2(ui.available_width(), BUTTON.y), egui::Button::new(shown).fill(t.accent));
    ui.spacing_mut().button_padding.x = padding;
    button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, crate::localized_format!("{}, stop spilling", label)));
    if button.on_hover_text(format!("{name}\n{}", text("Show the other strips again (Esc)"))).clicked() {
        app.mix_find.spill = None;
        ui.ctx().request_repaint();
    }
}

/// The Spill item at the top of a strip's name menu, on the strips other tracks can go into.
pub(super) fn spill_item(app: &mut SoundApp, ui: &mut Ui, id: TrackId) {
    if !app.engine.session().track(id).is_some_and(spillable) {
        return;
    }
    let on = app.mix_find.spill == Some(id);
    let label = text(if on { "Stop Spilling" } else { "Spill" });
    if ui.action(label).on_hover_text(text("Show only this strip, the tracks that go into it and the master")).clicked() {
        app.mix_find.spill = (!on).then_some(id);
        if !on {
            reveal(app);
        }
        ui.close();
    }
    ui.rule();
}
