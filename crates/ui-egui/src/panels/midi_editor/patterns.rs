//! The pattern menu and the song map in the MIDI Editor's header (#2394). A pattern is a MIDI clip
//! on the edited clip's track. The menu names the current one with its bars and lists them all,
//! with New, Duplicate and Rename. The map draws one block per pattern where it sits in the song.
//! Both run the `midi.pattern_*` commands; [`report`] says what they did, whoever ran them.
use super::{HEADER_H, SWITCH_GAP, announce, target_clip};
use crate::SoundApp;
use crate::controls::EditorUi as _;
use crate::localization::text;
use crate::theme::{Tokens, bold, regular};
use egui::{Align, Color32, Event, EventFilter, Id, Key, Popup, Rangef, Rect, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};
use serde_json::{Value, json};
use soundcraft_engine::cmd::{Pattern, patterns};
use soundcraft_model::{ClipId, TrackId};
use std::collections::BinaryHeap;
use std::sync::Arc;

/// The menu button's height, as the header's other buttons.
const BUTTON_H: f32 = 24.0;
const ROW_H: f32 = 24.0;
const MENU_W: f32 = 260.0;
/// The most pattern rows the open menu shows before it scrolls.
const MENU_ROWS: f32 = 12.0;
/// The narrowest map worth showing.
const MAP_MIN: f32 = 120.0;
/// The widest map beside the piano roll's and the fretboard's hints, which get the rest.
const MAP_MAX: f32 = 420.0;
/// How wide a block's click target is when its neighbours leave it the room.
const TARGET: f32 = 24.0;
/// The narrowest the current block is drawn.
const CURRENT_MIN: f32 = 4.0;
/// How wide any other block is painted at least.
const BLOCK_MIN: f32 = 2.0;

#[derive(Debug, Clone, Default)]
pub(crate) struct PatternUi {
    rename: Option<Rename>,
    /// The menu has just opened: put the focus on the current pattern's row.
    opening: bool,
    /// The map block the arrow keys have reached. Reaching one switches nothing; Enter does.
    reached: Option<ClipId>,
}

/// The name field over the menu button.
#[derive(Debug, Clone)]
struct Rename {
    clip: ClipId,
    text: String,
    focused: bool,
    /// The field was drawn, or opened, in this pass ([`keep_hidden_name`]).
    drawn: bool,
}

/// What was picked in the menu.
enum Pick {
    Edit(ClipId),
    New,
    Duplicate,
    Rename,
}

/// The track's patterns, and the one being edited.
struct Shown {
    track: TrackId,
    current: usize,
    all: Arc<Vec<Pattern>>,
}

impl Shown {
    /// `None` when no clip is edited. The list is read again only when the document changes.
    fn read(app: &SoundApp, ctx: &egui::Context) -> Option<Shown> {
        let s = app.engine.session();
        let clip = target_clip(app)?;
        let (track, _) = s.find_clip(clip)?;
        let (key, now) = (Id::unique("midi_patterns_cache"), (track, app.engine.revision));
        let all = match ctx.data(|d| d.get_temp::<((TrackId, u64), Arc<Vec<Pattern>>)>(key)) {
            Some((at, all)) if at == now => all,
            _ => {
                let all = Arc::new(patterns(s, track));
                ctx.data_mut(|d| d.insert_temp(key, (now, Arc::clone(&all))));
                all
            }
        };
        let current = all.iter().position(|p| p.clip == clip)?;
        Some(Shown { track, current, all })
    }
}

/// The bars as the menu shows them beside the name.
fn bars(p: &Pattern) -> String {
    if p.first_bar == p.last_bar {
        crate::localized_format!("bar {bar}", bar = p.first_bar)
    } else {
        crate::localized_format!("bars {first}–{last}", first = p.first_bar, last = p.last_bar)
    }
}

/// The name and bars as they are spoken.
fn spoken(name: &str, first: i64, last: i64) -> String {
    if first == last {
        crate::localized_format!("{name}, bar {bar}", name = name, bar = first)
    } else {
        crate::localized_format!("{name}, bars {first} to {last}", name = name, first = first, last = last)
    }
}

fn spoken_pattern(p: &Pattern) -> String {
    spoken(&p.name, p.first_bar, p.last_bar)
}

fn keys_tip(ui: &Ui) -> String {
    let mac = ui.ctx().os().is_mac();
    let key = |s| crate::shortcuts::display_shortcut(s, mac);
    crate::localized_format!("{previous} / {next}: previous / next pattern", previous = key("Alt+Up"), next = key("Alt+Down"))
}

/// `words` on one line, cut with an ellipsis at `width`.
fn line(ui: &Ui, words: &str, font: egui::FontId, color: Color32, width: f32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(words.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(0.0));
    ui.painter().layout_job(job)
}

/// The menu button's width: the same for every name, so switching moves nothing in the header.
fn button_width(header: f32) -> f32 {
    (header * 0.16).clamp(150.0, 220.0)
}

/// The pattern menu (or the name field while renaming) at `left`. Returns where the header goes on.
pub(super) fn menu(app: &mut SoundApp, ui: &mut Ui, header: Rect, left: f32) -> f32 {
    let Some(shown) = Shown::read(app, ui.ctx()) else { return left };
    let Some(now) = shown.all.get(shown.current) else { return left };
    let r = Rect::from_min_size(pos2(left, header.center().y - BUTTON_H / 2.0), vec2(button_width(header.width()), BUTTON_H));
    let next = r.max.x + SWITCH_GAP;
    let Some(give_focus) = rename_field(app, ui, r, now.clip) else { return next };
    let resp = ui.interact(r, ui.scope_id().with("midi_pattern_menu"), Sense::click());
    if give_focus {
        resp.request_focus();
    }
    let popup = Popup::default_response_id(&resp);
    let was_open = Popup::is_id_open(ui.ctx(), popup);
    paint_button(ui, r, now, resp.hovered() || was_open, resp.has_focus());
    let name = spoken_pattern(now);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
    let keys = keys_tip(ui);
    let resp = resp.on_hover_ui(|ui| {
        ui.label(&name);
        ui.label(&keys);
    });
    if resp.clicked() && !was_open {
        app.midi.patterns.opening = true;
    }
    let picked = Popup::menu(&resp).show(|ui| rows(app, ui, &shown)).and_then(|out| out.inner);
    if picked.is_some() {
        // A click closes the menu by itself; Enter on a row doesn't.
        Popup::close_id(ui.ctx(), popup);
    }
    let open = Popup::is_id_open(ui.ctx(), popup);
    ui.ctx().accesskit_node_builder(resp.id, |node| {
        node.set_has_popup(egui::accesskit::HasPopup::Menu);
        node.set_expanded(open);
        node.set_description(keys.as_str());
    });
    // After a choice with the mouse the keyboard goes back to the session, as with the header's other menus.
    let by_keyboard = picked.as_ref().is_some_and(|(_, pointer)| !pointer);
    if was_open && !open && (by_keyboard || ui.input(|i| i.key_pressed(Key::Escape))) {
        resp.request_focus();
    }
    if let Some((picked, _)) = picked {
        pick(app, now, picked);
    }
    next
}

fn paint_button(ui: &Ui, r: Rect, now: &Pattern, lit: bool, focused: bool) {
    let t = Tokens::current();
    ui.painter().rect(r, 3.0, t.panel_bg, Stroke::new(1.0, if lit { t.text } else { t.control_outline }), StrokeKind::Inside);
    let caret = pos2(r.max.x - 10.0, r.center().y);
    let arrow = vec![caret + vec2(-3.5, -2.0), caret + vec2(3.5, -2.0), caret + vec2(0.0, 2.5)];
    ui.painter().add(egui::Shape::convex_polygon(arrow, t.text, Stroke::NONE));
    let bars = line(ui, &bars(now), regular(11.0), t.text_dim, r.width() / 2.0);
    let end = caret.x - 8.0 - bars.size().x;
    ui.painter().galley(pos2(end, r.center().y - bars.size().y / 2.0), bars, t.text_dim);
    let name = line(ui, &now.name, bold(11.0), t.text, end - 8.0 - r.min.x - 7.0);
    ui.painter().galley(pos2(r.min.x + 7.0, r.center().y - name.size().y / 2.0), name, t.text);
    if focused {
        crate::widgets::focus_ring(ui.painter(), r);
    }
}

/// The open menu: every pattern on the track, then the actions. Returns what was picked, and whether
/// the pointer did it rather than the keyboard or a screen reader.
fn rows(app: &mut SoundApp, ui: &mut Ui, shown: &Shown) -> Option<(Pick, bool)> {
    let mut picked = None;
    ui.spacing_mut().item_spacing.y = 0.0;
    ui.set_width(MENU_W);
    let height = (MENU_ROWS * ROW_H).min(ui.ctx().content_rect().height() / 2.0);
    egui::ScrollArea::vertical().max_height(height).show(ui, |ui| {
        for (i, p) in shown.all.iter().enumerate() {
            let on = i == shown.current;
            let resp = row(ui, Some(on), &p.name, &bars(p), &spoken_pattern(p));
            if on && app.midi.patterns.opening && !ui.is_sizing_pass() {
                app.midi.patterns.opening = false;
                resp.request_focus();
                resp.scroll_to_me(Some(Align::Center));
            }
            if resp.gained_focus() {
                resp.scroll_to_me(None);
            }
            if resp.clicked() {
                picked = Some((Pick::Edit(p.clip), by_pointer(&resp)));
            }
        }
    });
    ui.rule();
    for (label, action) in [(text("New"), Pick::New), (text("Duplicate"), Pick::Duplicate), (text("Rename..."), Pick::Rename)] {
        let resp = row(ui, None, label, "", label);
        if resp.clicked() {
            picked = Some((action, by_pointer(&resp)));
        }
    }
    picked
}

/// Whether a click came from the pointer: `clicked` is also true for Enter, Space and screen readers.
fn by_pointer(resp: &egui::Response) -> bool {
    resp.clicked_by(egui::PointerButton::Primary)
}

/// One line of the menu. `on` is given for a pattern, a radio item with a dot when it is current.
fn row(ui: &mut Ui, on: Option<bool>, name: &str, end: &str, spoken: &str) -> egui::Response {
    let t = Tokens::current();
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
    resp.widget_info(|| match on {
        Some(on) => WidgetInfo::selected(Role::RadioButton, true, on, spoken),
        None => WidgetInfo::labeled(Role::Button, true, spoken),
    });
    if !ui.is_rect_visible(r) {
        return resp;
    }
    let lit = resp.hovered() || resp.has_focus();
    if lit {
        ui.painter().rect_filled(r, 3.0, t.row_selected);
    }
    let ink = if lit { t.on_row(t.text, 4.5) } else { t.text };
    if on == Some(true) {
        ui.painter().circle_filled(pos2(r.min.x + 10.0, r.center().y), 3.5, ink);
    }
    let end = line(ui, end, regular(12.0), ink, r.width() / 2.0);
    let at = r.max.x - 8.0 - end.size().x;
    let name = line(ui, name, if on == Some(true) { bold(12.0) } else { regular(12.0) }, ink, at - 8.0 - r.min.x - 20.0);
    ui.painter().galley(pos2(r.min.x + 20.0, r.center().y - name.size().y / 2.0), name, ink);
    ui.painter().galley(pos2(at, r.center().y - end.size().y / 2.0), end, ink);
    if resp.has_focus() {
        ui.painter().rect_stroke(r.shrink(1.0), 3.0, Stroke::new(1.5, ink), StrokeKind::Inside);
    }
    resp
}

/// Run what the menu picked on the pattern `now`. New and Duplicate open the name field on the new
/// pattern, whose automatic name stands unless another is typed.
fn pick(app: &mut SoundApp, now: &Pattern, picked: Pick) {
    let done = match picked {
        Pick::Edit(clip) => app.run_quietly("midi.pattern_select", json!({"clip": clip})).map(drop),
        Pick::New => app.run_quietly("midi.pattern_new", json!({"clip": now.clip})).map(|v| rename(app, &v)),
        Pick::Duplicate => app.run_quietly("midi.pattern_duplicate", json!({"clip": now.clip})).map(|v| rename(app, &v)),
        Pick::Rename => {
            app.midi.patterns.rename = Some(Rename { clip: now.clip, text: now.name.clone(), focused: false, drawn: true });
            Ok(())
        }
    };
    if let Err(e) = done {
        announce(app, crate::localization::error_text(&e));
    }
}

fn rename(app: &mut SoundApp, made: &Value) {
    if let Some(clip) = made["clip"].as_u64() {
        app.midi.patterns.rename =
            Some(Rename { clip: ClipId(clip), text: made["name"].as_str().unwrap_or_default().to_string(), focused: false, drawn: true });
    }
}

/// The name field, in the menu button's place. `None` while it is open; once it is closed (or none
/// was open), whether the button takes the focus back: after Enter and Esc it does. Leaving the
/// field keeps what was typed, as Enter does; Esc keeps the old name.
fn rename_field(app: &mut SoundApp, ui: &mut Ui, r: Rect, current: ClipId) -> Option<bool> {
    let Some(mut rename) = app.midi.patterns.rename.take() else { return Some(false) };
    if rename.clip != current {
        keep_name(app, &rename);
        return Some(false);
    }
    let id = ui.scope_id().with("midi_pattern_name");
    let edit = egui::TextEdit::singleline(&mut rename.text).id(id).font(regular(11.0)).margin(egui::Margin::symmetric(6, 1));
    let t = Tokens::current();
    let mut field = ui.new_child(egui::UiBuilder::new().max_rect(r));
    // The selected name in the colour for text on the accent: the theme's own is hard to read in Light. The same
    // stroke would outline the field, so the outline is drawn here.
    field.visuals_mut().selection.bg_fill = t.accent;
    field.visuals_mut().selection.stroke.color = t.on_selection;
    let resp = field.add_sized(r.size(), edit);
    ui.painter().rect_stroke(r, 3.0, Stroke::new(1.5, t.text), StrokeKind::Inside);
    ui.ctx().accesskit_node_builder(id, |node| node.set_label(text("Pattern name")));
    if !rename.focused {
        // The whole name is selected, so typing replaces it.
        let mut state = egui::text_edit::TextEditState::load(ui.ctx(), id).unwrap_or_default();
        let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(rename.text.chars().count()));
        state.cursor.set_char_range(Some(all));
        state.store(ui.ctx(), id);
        resp.request_focus();
        rename.focused = true;
    } else if !resp.has_focus() {
        let (enter, escape) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
        if !escape {
            keep_name(app, &rename);
        }
        return Some(enter || escape);
    }
    rename.drawn = true;
    app.midi.patterns.rename = Some(rename);
    None
}

/// Rename the clip as typed and say so in the editor.
fn keep_name(app: &mut SoundApp, rename: &Rename) {
    if let Some(said) = apply_name(app, rename) {
        announce(app, said);
    }
}

/// End of a UI pass: a name field that is no longer drawn (the editor was closed, or another tab or
/// window is in front) keeps what was typed, as leaving the field does.
pub(crate) fn keep_hidden_name(app: &mut SoundApp) {
    if app.midi.patterns.rename.as_mut().is_some_and(|r| !std::mem::take(&mut r.drawn)) {
        close_name(app);
    }
}

/// The editor goes out of sight: a name being typed is kept, and said on the status line, as the
/// editor's own live region is gone.
pub(crate) fn close_name(app: &mut SoundApp) {
    if let Some(rename) = app.midi.patterns.rename.take()
        && let Some(said) = apply_name(app, &rename)
    {
        app.ui.say(said);
    }
}

/// [`close_name`], unless the editor is still shown.
pub(crate) fn close_name_if_hidden(app: &mut SoundApp) {
    if !app.ui.show_midi_editor {
        close_name(app);
    }
}

/// After Undo or Redo: a name being typed is dropped, as the Rename Clip dialog is. Kept later, it
/// would be a new edit, which clears what Redo can bring back; and its clip can be gone, and a new
/// one get the same id.
pub(crate) fn forget_name(app: &mut SoundApp) {
    app.midi.patterns.rename = None;
}

/// Rename the clip as typed; what to say about it, when there was something to do.
fn apply_name(app: &mut SoundApp, rename: &Rename) -> Option<String> {
    let name = rename.text.trim();
    let same = app.engine.session().find_clip(rename.clip).is_none_or(|(_, c)| c.name == name);
    if name.is_empty() || same {
        return None;
    }
    Some(match app.run("clip.rename", json!({"clip": rename.clip, "name": name})) {
        Ok(_) => crate::localized_format!("Renamed to {name}", name = name),
        Err(e) => crate::localization::error_text(&e),
    })
}

/// The map's width in the piano roll and the fretboard, where it shares the strip with at least
/// `count` of text; `None` when it doesn't fit.
pub(super) fn map_width(header: Rect, left: f32, count: f32) -> Option<f32> {
    let room = header.max.x - 8.0 - count - SWITCH_GAP - left;
    (room >= MAP_MIN).then(|| room.min(MAP_MAX))
}

/// The map in what the Step Sequencer's header has left, when that is enough.
pub(super) fn map_to_edge(app: &mut SoundApp, ui: &mut Ui, header: Rect, left: f32) {
    let width = header.max.x - 8.0 - left;
    if width >= MAP_MIN {
        map(app, ui, header, left, width);
    }
}

/// The part of the header, in x, where a click picks each block. A block thinner than [`TARGET`]
/// reaches past its edges into its neighbours, which give way in proportion to their own width.
/// `blocks` are the drawn edges in timeline order; the zones never overlap. Where clips do (one placed
/// over a time-locked clip), a block is clicked where it is seen, the `current` one being drawn on
/// top. So is one so thin that it is painted wider than it is, over the start of the next ones.
/// A block seen in several parts has its other parts in the second list, by its index and in its order.
fn click_zones(blocks: &[(f32, f32)], current: usize, well: Rangef) -> (Vec<(f32, f32)>, Vec<(usize, (f32, f32))>) {
    let middle = |(a, b): (f32, f32)| (a + b) / 2.0;
    let reach = |(a, b): (f32, f32)| ((b - a) / 2.0).max(TARGET / 2.0);
    let least = |i: usize| if i == current { CURRENT_MIN } else { BLOCK_MIN };
    let thin = |i: usize, (a, b): (f32, f32)| b - a < least(i);
    // Where block `i` gives way to the next. A thin one keeps what shows of it, whichever side it is on.
    let split = |i: usize| {
        let (a, b) = (*blocks.get(i)?, *blocks.get(i + 1)?);
        let x = (middle(a) * reach(b) + middle(b) * reach(a)) / (reach(a) + reach(b));
        let x = if thin(i, a) { x.max((a.0 + least(i)).min(b.0)) } else { x };
        Some(if thin(i + 1, b) { x.min(b.0) } else { x })
    };
    // A thin current block is painted last, so over all the blocks that start under it.
    let on_top = blocks.get(current).filter(|b| thin(current, **b)).map(|b| (b.0, b.0 + CURRENT_MIN));
    let zone = |i: usize, block: (f32, f32)| {
        let (c, h) = (middle(block), reach(block));
        let lo = i.checked_sub(1).and_then(split).map_or(c - h, |x| x.max(c - h)).min(c);
        let hi = split(i).map_or(c + h, |x| x.min(c + h)).max(c);
        let (lo, hi) = match on_top {
            Some((a, b)) if i == current => (lo.min(a), hi.max(b)),
            Some((a, _)) if i < current => (lo.min(a), hi.min(a)),
            Some((_, b)) => (lo.max(b), hi.max(b)),
            None => (lo, hi),
        };
        (lo.max(well.min).min(well.max), hi.min(well.max).max(well.min))
    };
    let zones: Vec<(f32, f32)> = blocks.iter().enumerate().map(|(i, b)| zone(i, *b)).collect();
    if blocks.iter().zip(blocks.iter().skip(1)).all(|(a, b)| a.1 <= b.0) {
        return (zones, Vec::new());
    }
    let drawn = |i: usize, (a, b): (f32, f32)| (a.max(well.min), b.max(a + least(i)).min(well.max));
    let seen: Vec<(f32, f32)> = blocks.iter().enumerate().map(|(i, b)| drawn(i, *b)).collect();
    // In timeline order, so a block touches no other when all before it have ended and the next starts after it.
    let mut ended = f32::NEG_INFINITY;
    let nexts = blocks.iter().skip(1).map(|b| b.0).chain([f32::INFINITY]);
    let alone: Vec<bool> = blocks
        .iter()
        .zip(nexts)
        .map(|(b, next)| {
            let before = ended;
            ended = before.max(b.1);
            before <= b.0 && b.1 <= next
        })
        .collect();
    let is_alone = |i: usize| alone.get(i) == Some(&true);
    let on_current = seen.get(current).copied().filter(|_| !is_alone(current) || on_top.is_some());
    let mut free = Topmost::of(zones.iter().copied().enumerate().filter(|(i, _)| is_alone(*i)));
    let mut drawn_at = Topmost::of(seen.iter().copied().enumerate());
    let mut near = Topmost::of(zones.iter().copied().enumerate());
    // What a click at `x` picks: an overlapped current block, then a block with its place to itself,
    // with its reach, then the last one drawn there, then whichever reaches into the empty space.
    let mut picks = |x: f32| {
        let now = on_current.filter(|z| z.0 <= x && x < z.1).map(|_| current);
        now.or_else(|| free.at(x)).or_else(|| drawn_at.at(x)).or_else(|| near.at(x))
    };
    let mut edges: Vec<f32> = seen.iter().chain(&zones).flat_map(|z| [z.0, z.1]).collect();
    edges.sort_by(f32::total_cmp);
    // Parts under half a point are no target; leaving them out keeps a crowded map cheap.
    edges.dedup_by(|b, a| *b - *a < 0.5);
    let mut parts: Vec<(usize, (f32, f32))> = Vec::new();
    for (a, b) in edges.iter().copied().zip(edges.iter().copied().skip(1)) {
        let Some(i) = picks((a + b) / 2.0) else { continue };
        match parts.last_mut() {
            Some((last, z)) if *last == i && z.1 == a => z.1 = b,
            _ => parts.push((i, (a, b))),
        }
    }
    // A block with no part in sight has no width to click; the keyboard and the menu still reach it.
    let mut first: Vec<Option<(f32, f32)>> = vec![None; blocks.len()];
    parts.retain(|(i, z)| match first.get_mut(*i) {
        Some(slot @ None) => {
            *slot = Some(*z);
            false
        }
        _ => true,
    });
    parts.sort_by_key(|(i, _)| *i);
    (first.into_iter().zip(&seen).map(|(z, s)| z.unwrap_or((s.0, s.0))).collect(), parts)
}

/// The last of a list of intervals to cover a point, for points asked in rising order. Each interval is taken in
/// and dropped once, however many overlap.
struct Topmost {
    /// The intervals by where they start, each with its block.
    by_start: Vec<(usize, (f32, f32))>,
    /// How many of them have started.
    taken: usize,
    /// The blocks that have started, the last on top, and their places in `by_start`. Some may have ended.
    started: BinaryHeap<(usize, usize)>,
}

impl Topmost {
    fn of(intervals: impl Iterator<Item = (usize, (f32, f32))>) -> Topmost {
        let mut by_start: Vec<_> = intervals.collect();
        by_start.sort_by(|a, b| a.1.0.total_cmp(&b.1.0));
        Topmost { by_start, taken: 0, started: BinaryHeap::new() }
    }

    fn at(&mut self, x: f32) -> Option<usize> {
        while let Some((block, _)) = self.by_start.get(self.taken).filter(|(_, z)| z.0 <= x) {
            self.started.push((*block, self.taken));
            self.taken += 1;
        }
        while let Some((block, at)) = self.started.peek().copied() {
            if self.by_start.get(at).is_some_and(|(_, z)| x < z.1) {
                return Some(block);
            }
            self.started.pop();
        }
        None
    }
}

/// The song map: the whole song from left to right, a block per pattern, the current one filled,
/// outlined and taller, and a line under the part the timeline shows. A click edits the pattern.
/// It is one Tab stop: arrows, Home and End move the focus along the blocks, and Enter edits.
pub(super) fn map(app: &mut SoundApp, ui: &mut Ui, header: Rect, left: f32, width: f32) {
    let Some(Shown { track, current, all }) = Shown::read(app, ui.ctx()) else { return };
    let t = Tokens::current();
    let area = Rect::from_min_size(pos2(left, header.min.y), vec2(width, HEADER_H));
    let well = Rect::from_min_max(area.min + vec2(0.0, 2.0), area.max - vec2(0.0, 5.0));
    ui.painter().rect_stroke(well, 2.0, Stroke::new(1.0, t.border_light), StrokeKind::Outside);
    let s = app.engine.session();
    let song = s.content_end().max(1) as f64;
    let x_of = |at: i64| well.min.x + (at.max(0) as f64 / song).min(1.0) as f32 * well.width();
    let blocks: Vec<(f32, f32)> = all.iter().map(|p| (x_of(p.range.start), x_of(p.range.end))).collect();
    // The part the timeline shows.
    let zoom = &s.edit.zoom;
    let [x0, _, x1, _] = app.edit_layout.timeline;
    let shows = (x_of(zoom.scroll), x_of(zoom.scroll.saturating_add(soundcraft_time::to_samples(f64::from(x1 - x0) * zoom.samples_per_px))));
    if x1 > x0 && shows.1 > shows.0 {
        let line = Rect::from_x_y_ranges(shows.0..=shows.1.max(shows.0 + 2.0), well.max.y + 2.0..=well.max.y + 4.0);
        ui.painter().rect_filled(line, 1.0, t.text_dim);
    }

    let group = ui.scope_id().with("midi_song_map");
    let track_name = s.track(track).map(|t| t.name.clone()).unwrap_or_default();
    let mut child = ui.new_child(egui::UiBuilder::new().scope_id(group).max_rect(area));
    let ui = &mut child;
    ui.ctx().accesskit_node_builder(ui.unique_id(), |node| {
        node.set_role(egui::accesskit::Role::RadioGroup);
        node.set_label(crate::localized_format!("Patterns on {track}", track = track_name));
        node.set_size_of_set(all.len());
    });
    let block_id = |i: usize| all.get(i).map(|p| group.with(p.clip.0));
    let stop = app.midi.patterns.reached.and_then(|c| all.iter().position(|p| p.clip == c)).unwrap_or(current);
    let keys = keys_tip(ui);
    let (mut chosen, mut focused, mut current_lit) = (None, None, false);
    let (zones, more) = click_zones(&blocks, current, well.x_range());
    let mut more = more.into_iter().peekable();
    for (i, ((p, block), zone)) in all.iter().zip(&blocks).zip(zones).enumerate() {
        let hit = Rect::from_x_y_ranges(zone.0..=zone.1, area.y_range());
        // Only one block takes the keyboard's focus; the others still click.
        let resp = ui.interact(hit, group.with(p.clip.0), if i == stop { Sense::click() } else { Sense::CLICK });
        let name = || spoken_pattern(p);
        resp.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, i == current, name()));
        ui.ctx().accesskit_node_builder(resp.id, |node| {
            node.set_position_in_set(i);
        });
        // The rest of a block another one is drawn over.
        let rest = std::iter::from_fn(|| more.next_if(|(of, _)| *of == i));
        let resp = rest.enumerate().fold(resp, |resp, (k, (_, part))| {
            resp | ui.interact(Rect::from_x_y_ranges(part.0..=part.1, area.y_range()), group.with((p.clip.0, k)), Sense::CLICK)
        });
        let tip = |ui: &mut Ui| {
            ui.label(name());
            ui.label(&keys);
        };
        let resp = resp.on_hover_ui(tip);
        if resp.has_focus() {
            focused = Some(i);
            resp.show_tooltip_ui(tip);
        }
        if resp.clicked() {
            chosen = Some(p.clip);
        }
        let lit = resp.hovered() || resp.has_focus();
        if i == current {
            current_lit = lit;
        } else {
            paint_block(ui, well, *block, lit);
        }
    }
    if let Some(b) = blocks.get(current) {
        // Last, so no neighbour covers it.
        let r = Rect::from_x_y_ranges(b.0..=b.1.max(b.0 + CURRENT_MIN), well.y_range());
        ui.painter().rect(
            r,
            2.0,
            if current_lit { t.accent.lerp_to_gamma(t.text, 0.25) } else { t.accent },
            Stroke::new(1.5, t.text),
            StrokeKind::Outside,
        );
    }
    if let Some(b) = focused.and_then(|i| blocks.get(i)) {
        crate::widgets::focus_ring(ui.painter(), Rect::from_x_y_ranges(b.0..=b.1.max(b.0 + 4.0), well.y_range()).expand(1.0));
    }
    if let (Some(at), Some(id)) = (focused, focused.and_then(block_id)) {
        ui.memory_mut(|m| m.set_focus_lock_filter(id, EventFilter { horizontal_arrows: true, ..Default::default() }));
        let to = map_key(ui).map(|key| match key {
            Key::ArrowLeft => at.saturating_sub(1),
            Key::ArrowRight => (at + 1).min(all.len().saturating_sub(1)),
            Key::Home => 0,
            _ => all.len().saturating_sub(1),
        });
        if let Some(to) = to {
            app.midi.patterns.reached = all.get(to).map(|p| p.clip);
            if let Some(id) = block_id(to) {
                ui.memory_mut(|m| m.request_focus(id));
            }
        }
    } else if !block_id(stop).is_some_and(|id| ui.memory(|m| m.has_focus(id))) {
        app.midi.patterns.reached = None;
    }
    if let Some(clip) = chosen {
        app.midi.patterns.reached = None;
        // The clicked block stays the one the keyboard is on.
        if focused.is_some() {
            ui.memory_mut(|m| m.request_focus(group.with(clip.0)));
        }
        if let Err(e) = app.run_quietly("midi.pattern_select", json!({"clip": clip})) {
            announce(app, crate::localization::error_text(&e));
        }
    }
}

fn map_key(ui: &Ui) -> Option<Key> {
    ui.input_mut(|i| {
        let plain = i.modifiers.is_none();
        [Key::ArrowLeft, Key::ArrowRight, Key::Home, Key::End].into_iter().find(|k| plain && i.consume_key(egui::Modifiers::NONE, *k))
    })
}

fn paint_block(ui: &Ui, well: Rect, (a, b): (f32, f32), lit: bool) {
    let t = Tokens::current();
    // A point of space tells neighbours apart; the thinnest block is still seen.
    let r = Rect::from_x_y_ranges(a..=(b - 1.0).max(a + BLOCK_MIN), well.shrink2(vec2(0.0, 2.0)).y_range());
    let fill = if lit { t.accent } else { t.panel_bg2.lerp_to_gamma(t.accent, 0.4) };
    ui.painter().rect(r, 1.5, fill, Stroke::new(1.0, t.accent), StrokeKind::Inside);
}

/// Alt+Up and Alt+Down while a control of the editor in `editor` has the keyboard (a step, a fret,
/// a header button): the app's shortcuts leave those keys to it. Taken out of the input, so the
/// control doesn't move too. A text field keeps them, and with nothing focused the shortcuts run.
pub(super) fn keys(app: &mut SoundApp, ui: &Ui, editor: Rect) {
    let ctx = ui.ctx();
    let here =
        ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)).is_some_and(|r| r.layer_id == ui.layer_id() && editor.intersects(r.rect));
    if !here || !crate::framework::widget_has_keyboard(ctx) || ctx.text_edit_focused() {
        return;
    }
    let mut step = None;
    ui.input_mut(|i| {
        i.events.retain(|e| match e {
            Event::Key { key: key @ (Key::ArrowUp | Key::ArrowDown), pressed: true, repeat, modifiers, .. } if *modifiers == egui::Modifiers::ALT => {
                if !repeat {
                    step = Some(*key);
                }
                false
            }
            _ => true,
        });
    });
    let id = match step {
        Some(Key::ArrowUp) => "midi.pattern_previous",
        Some(_) => "midi.pattern_next",
        None => return,
    };
    if let Err(e) = app.run_quietly(id, json!({})) {
        announce(app, crate::localization::error_text(&e));
    }
}

/// A pattern command that names no clip is about the one the editor has open. The engine doesn't know which that is
/// while the selection reaches several, as after Select All.
pub(crate) fn name_open_clip(app: &SoundApp, id: &str, params: &mut serde_json::Value) {
    let names_none = params.get("clip").is_none()
        && match id {
            "midi.pattern_previous" | "midi.pattern_next" | "midi.pattern_new" | "midi.pattern_duplicate" => true,
            "midi.patterns" => params.get("track").is_none(),
            // Off, the editor stays on the clip it shows.
            "midi.follow_track" => params["on"] == false,
            _ => false,
        };
    if !names_none {
        return;
    }
    if params.is_null() {
        *params = json!({});
    }
    if let (Some(clip), Some(p)) = (super::target_clip(app), params.as_object_mut()) {
        p.insert("clip".into(), json!(clip));
    }
}

/// `midi.patterns` calls the clip the editor has open the current one, for the same reason.
pub(crate) fn mark_open_clip(app: &SoundApp, id: &str, reply: &mut Value) {
    if id == "midi.patterns"
        && let Some(open) = super::target_clip(app)
        && reply["patterns"].as_array().is_some_and(|all| all.iter().any(|p| p["clip"] == json!(open)))
    {
        reply["current"] = json!(open);
    }
}

/// After a `midi.pattern_*` command, from the editor, a key or an agent: say what happened, on the
/// status line and to screen readers, and scroll the timeline to the pattern if it is out of view.
pub(crate) fn report(app: &mut SoundApp, id: &str, v: &Value) {
    let bar = |key: &str| v["bars"][key].as_i64().unwrap_or(0);
    let pattern = spoken(v["name"].as_str().unwrap_or_default(), bar("first"), bar("last"));
    app.ui.status = match id {
        "midi.pattern_new" => crate::localized_format!("New pattern: {pattern}", pattern = pattern),
        "midi.pattern_duplicate" if v["replaced_automation"] == true => {
            crate::localized_format!("Duplicated to {pattern}. This replaced automation that was there; Undo brings it back.", pattern = pattern)
        }
        "midi.pattern_duplicate" => crate::localized_format!("Duplicated to {pattern}", pattern = pattern),
        "midi.pattern_next" if v["moved"] == false => crate::localized_format!("{pattern} is the last pattern", pattern = pattern),
        "midi.pattern_previous" if v["moved"] == false => crate::localized_format!("{pattern} is the first pattern", pattern = pattern),
        _ => crate::localized_format!("Editing {pattern}", pattern = pattern),
    };
    app.ui.announce_status();
    let (Some(start), Some(end)) = (v["start"].as_i64(), v["end"].as_i64()) else { return };
    let [x0, _, x1, _] = app.edit_layout.timeline;
    let zoom = &app.engine.session().edit.zoom;
    let shown = soundcraft_time::to_samples(f64::from(x1 - x0) * zoom.samples_per_px);
    if shown > 0 && (start < zoom.scroll || end.min(start.saturating_add(shown)) > zoom.scroll.saturating_add(shown)) {
        // A little of what comes before it stays in view, when the pattern leaves the room.
        let lead = (shown / 10).min(shown.saturating_sub(end.saturating_sub(start)).max(0));
        let _ = app.engine.execute("view.scroll", &json!({"to": start.saturating_sub(lead).max(0)}));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bar-long fill between two eight-bar patterns, on a map where it is 5 points wide.
    #[test]
    fn a_short_pattern_is_easier_to_click_than_it_is_wide() {
        let blocks = [(0.0, 40.0), (40.0, 45.0), (45.0, 85.0)];
        let (zones, _) = click_zones(&blocks, 0, Rangef::new(0.0, 85.0));
        let width = |i: usize| zones[i].1 - zones[i].0;
        assert!(width(1) > 3.0 * 5.0, "the fill's target is {} wide", width(1));
        assert!(width(0) > width(1) && width(2) > width(1), "its neighbours keep most of theirs: {zones:?}");
        assert!(zones.windows(2).all(|z| z[0].1 <= z[1].0 + 0.001), "a click picks one pattern: {zones:?}");
    }

    #[test]
    fn a_crowded_map_shares_its_width_and_leaves_no_block_out() {
        let blocks: Vec<(f32, f32)> = (0u16..100).map(|i| (f32::from(i) * 2.0, f32::from(i) * 2.0 + 2.0)).collect();
        let (zones, _) = click_zones(&blocks, 0, Rangef::new(0.0, 200.0));
        // The current block is painted over the whole of the next one, which the keyboard and the menu still reach.
        let hidden = |b: (f32, f32)| b.0 > 0.0 && b.1 <= CURRENT_MIN;
        assert!(zones.iter().zip(&blocks).all(|(z, b)| hidden(*b) || z.1 - z.0 > 1.0), "{zones:?}");
    }

    /// Patterns next to each other, thinner on the map than a block is painted: a click picks the
    /// block that shows there, the current one or else the one that starts last.
    #[test]
    fn a_click_among_blocks_thinner_than_they_are_painted_picks_the_one_that_shows() {
        let widths = [0.3f32, 0.9, 0.5, 1.7, 0.6];
        let mut blocks = Vec::new();
        let mut x = 0.0;
        while x < 160.0 {
            let w = widths[blocks.len() % widths.len()];
            blocks.push((x, x + w));
            x += w;
        }
        let well = Rangef::new(0.0, x);
        for current in [0, 1, 7, blocks.len() / 2, blocks.len() - 1] {
            let (zones, more) = click_zones(&blocks, current, well);
            let painted = |i: usize| (blocks[i].0, blocks[i].0 + if i == current { CURRENT_MIN } else { BLOCK_MIN });
            let over = |(a, b): (f32, f32), x: f32| a < x && x < b;
            for step in 0u16..1600 {
                let x = f32::from(step) * 0.1 + 0.05;
                let shows = if over(painted(current), x) { Some(current) } else { (0..blocks.len()).rfind(|i| over(painted(*i), x)) };
                let edge = blocks.iter().any(|b| (b.0 - x).abs() < 0.01);
                let hit: Vec<usize> = (0..blocks.len()).filter(|i| over(zones[*i], x)).collect();
                assert!(more.is_empty() && (edge || hit == Vec::from_iter(shows)), "at {x} with {current} current: {hit:?}, {shows:?} shows");
            }
        }
    }

    /// The same with a wide neighbour, and next to clips that overlap elsewhere on the track.
    #[test]
    fn a_thin_current_block_is_clicked_all_over_what_is_painted_of_it() {
        for overlapped in [false, true] {
            let mut blocks = vec![(0.0, 40.0), (40.0, 40.4), (40.4, 41.0), (41.0, 90.0), (90.0, 120.0)];
            if overlapped {
                blocks.push((100.0, 110.0));
            }
            let (zones, more) = click_zones(&blocks, 1, Rangef::new(0.0, 120.0));
            for x in [40.2, 40.7, 41.5, 43.9] {
                let hit: Vec<usize> =
                    zones.iter().copied().enumerate().chain(more.iter().copied()).filter(|(_, z)| z.0 < x && x < z.1).map(|(i, _)| i).collect();
                assert_eq!(hit, [1], "at {x}: {zones:?} and {more:?}");
            }
        }
    }

    /// A clip placed over a time-locked one leaves both on the track.
    #[test]
    fn a_pattern_over_another_is_clicked_where_it_is_drawn_while_it_is_current() {
        let blocks = [(0.0, 120.0), (12.0, 24.0), (60.0, 80.0), (120.0, 160.0)];
        for current in [1, 2] {
            let (zones, _) = click_zones(&blocks, current, Rangef::new(0.0, 160.0));
            assert_eq!(zones[current], blocks[current], "the current block's target is what is seen of it");
            assert!(zones.windows(2).all(|z| z[0].1 <= z[1].0), "a click picks one pattern: {zones:?}");
        }
    }

    /// The long pattern shows on both sides of the short one over it, whichever is current.
    #[test]
    fn every_part_of_a_pattern_that_shows_can_be_clicked() {
        let blocks = [(0.0, 120.0), (12.0, 24.0), (60.0, 80.0), (120.0, 160.0)];
        for (current, seen) in [
            (0, [(6.0, 0), (18.0, 0), (40.0, 0), (70.0, 0), (100.0, 0), (140.0, 3)]),
            (1, [(6.0, 0), (18.0, 1), (40.0, 0), (70.0, 2), (100.0, 0), (140.0, 3)]),
            (3, [(6.0, 0), (14.0, 1), (40.0, 0), (70.0, 2), (100.0, 0), (140.0, 3)]),
        ] {
            let (zones, more) = click_zones(&blocks, current, Rangef::new(0.0, 160.0));
            for (x, on_top) in seen {
                let hit: Vec<usize> =
                    zones.iter().copied().enumerate().chain(more.iter().copied()).filter(|(_, z)| z.0 < x && x < z.1).map(|(i, _)| i).collect();
                assert_eq!(hit, [on_top], "at {x} with {current} current: {zones:?} and {more:?}");
            }
        }
    }

    /// A large song: thousands of patterns, most of them over others. A click still picks the block that is
    /// painted on top there, and never two.
    #[test]
    fn a_click_among_thousands_of_overlapping_patterns_picks_the_one_on_top() {
        let width = 1200.0;
        let mut blocks: Vec<(f32, f32)> = (0u16..4000)
            .map(|i| {
                let from = f32::from(i.wrapping_mul(7919) % 4000) * width / 4000.0;
                (from, (from + 2.0 + f32::from(i % 97)).min(width))
            })
            .collect();
        blocks.sort_by(|a, b| a.0.total_cmp(&b.0));
        for current in [0, 1500, 3999] {
            let (zones, more) = click_zones(&blocks, current, Rangef::new(0.0, width));
            let mut parts: Vec<(usize, (f32, f32))> = zones.into_iter().enumerate().chain(more).filter(|(_, z)| z.0 < z.1).collect();
            parts.sort_by(|a, b| a.1.0.total_cmp(&b.1.0));
            assert!(parts.windows(2).all(|p| p[0].1.1 <= p[1].1.0), "a click picks one pattern");
            for (picked, (from, to)) in parts {
                let x = (from + to) / 2.0;
                let over = |i: &usize| blocks[*i].0 <= x && x < blocks[*i].1.max(blocks[*i].0 + if *i == current { CURRENT_MIN } else { BLOCK_MIN });
                let top = if over(&current) { Some(current) } else { (0..blocks.len()).rfind(over) };
                assert_eq!(Some(picked), top, "at {x} with {current} current");
            }
        }
    }

    /// The map's blocks and marks against what they are drawn on, in both themes.
    #[test]
    fn the_map_and_the_menu_button_meet_contrast_in_both_themes() {
        for (theme, t) in [("dark", Tokens::DARK), ("light", Tokens::LIGHT)] {
            let pairs = [
                ("a block's edge on the map", t.accent, t.panel_bg2, 3.0),
                ("the current block's outline on the map", t.text, t.panel_bg2, 3.0),
                ("the line under the shown part on the header", t.text_dim, t.panel_bg2, 3.0),
                ("the name on the button", t.text, t.panel_bg, 4.5),
                ("the bars on the button", t.text_dim, t.panel_bg, 4.5),
                ("the button's edge on the header", t.control_outline, t.panel_bg2, 3.0),
                ("a menu row under the pointer", t.text, t.row_selected, 4.5),
                ("the selected name in the name field", t.on_selection, t.accent, 4.5),
            ];
            for (what, fg, bg, min) in pairs {
                let got = crate::theme::contrast_ratio(fg, bg);
                assert!(got >= min, "{theme}: {what} has contrast {got}, needs {min}");
            }
        }
    }
}
