//! The controls a built-in plugin's own window is made of: panels with knobs, value boxes, choices and switches. Every
//! control edits its parameter as a row of the parameter list does.

use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};
use soundcraft_dsp::{ParamInfo, PluginInfo, Unit};

use super::plugins::{ParamAt, edit_param, value_text};
use super::{SoundApp, Tokens, Ui, bold, regular};
use crate::fader::Fader;
use crate::knob::Knob;
use crate::localization::text;
use crate::skin::{self, Skin};
use crate::theme::{is_light, mono};
use crate::widgets::{focus_ring, shade, show_focus_round};

/// The parameter values a window shows.
pub(super) type Values = std::collections::BTreeMap<String, f32>;

/// The box a value stands in, number and unit together, as `skin` or the theme draws it. The Flat look has no box: with
/// `left` its value stands under its name, else in the middle.
fn value_box(p: &egui::Painter, rect: Rect, value: &str, skin: Option<&Skin>, left: bool) {
    match skin {
        Some(skin) if skin.flat => return skin.words(p, rect, value, left),
        Some(skin) => return skin.reading(p, rect, value),
        None => {}
    }
    let t = Tokens::current();
    p.rect(rect, 3.0, t.slot_bg, Stroke::new(1.0, t.button_border), StrokeKind::Inside);
    p.with_clip_rect(rect.intersect(p.clip_rect())).text(rect.center(), Align2::CENTER_CENTER, value, mono(11.0), t.text);
}

/// From a panel's edge to its words.
pub(super) const INSET: f32 = 12.0;
/// A value's box narrower than this leaves out the unit.
pub(super) const NARROW: f32 = 44.0;
/// How round the outer ends of a strip of choices are.
const STRIP: u8 = 8;
/// How many segments a level's bar has.
const SEGMENTS: u8 = 60;

/// Where a control stands in its panel: its name and value from `x`, its knob round `knob`, both at height `y`.
pub(super) struct Row {
    pub x: f32,
    pub y: f32,
    pub field: f32,
    pub knob: f32,
    pub radius: f32,
}

/// A `value` in `rect` that can't be changed here; `says` names it and says it for screen readers. `left` as for
/// [`value_box`].
pub(super) fn fixed_value(ui: &Ui, rect: Rect, [says, value]: [&str; 2], skin: Option<&Skin>, left: bool) {
    value_box(ui.painter(), rect, value, skin, left);
    let resp = ui.interact(rect, ui.scope_id().with(("fixed value", rect.min.x.to_bits(), rect.min.y.to_bits())), Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), says));
    resp.on_hover_text(says);
}

/// The value `x` of `p` as the box `rect` shows it. The words beside a narrow box say the unit.
fn value_box_words(ui: &Ui, p: &ParamInfo, x: f32, rect: Rect) -> String {
    let value = value_text(ui, p, x);
    if rect.width() < NARROW { value.split(' ').next().unwrap_or_default().to_owned() } else { value }
}

/// `words` at `at`, cut short at `width`. Returns where they end.
fn line(ui: &Ui, (at, align): (Pos2, Align2), words: &str, font: egui::FontId, color: Color32, width: f32) -> f32 {
    let mut job = egui::text::LayoutJob::simple_singleline(words.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(1.0));
    let galley = ui.painter().layout_job(job);
    let rect = align.anchor_size(at, galley.size());
    ui.painter().galley(rect.min, galley, color);
    rect.right()
}

/// The word on a key in `rect`, bold while the key is `on`.
fn key_word(ui: &Ui, rect: Rect, word: &str, on: bool, ink: Color32, skin: Option<&Skin>) {
    let font = if on { bold(11.0) } else { regular(11.0) };
    let font = skin.map_or(font.clone(), |skin| skin.font(font));
    line(ui, (rect.center(), Align2::CENTER_CENTER), word, font, ink, rect.width() - 4.0);
}

/// One panel of a plugin's window being drawn.
pub(super) struct Panel<'a> {
    pub app: &'a mut SoundApp,
    pub at: &'a ParamAt<'a>,
    pub info: &'static PluginInfo,
    pub params: &'a Values,
    pub rect: Rect,
    pub color: Color32,
    pub lit: bool,
    /// What draws the panel and its controls, unless they are drawn in the theme's colours.
    pub skin: Option<&'a Skin>,
    /// Whether values stand under their names, not under their knobs.
    pub left: bool,
    /// What the next control's box shows in place of its value.
    pub instead: Option<String>,
}

impl Panel<'_> {
    pub(super) fn value(&self, id: &str) -> f32 {
        self.params.get(id).copied().or_else(|| self.info.param(id).map(|p| p.default)).unwrap_or(0.0)
    }

    /// A point `x` from the panel's middle and `y` below its top.
    pub(super) fn spot(&self, x: f32, y: f32) -> Pos2 {
        pos2(self.rect.center().x + x, self.rect.top() + y)
    }

    /// A point from the panel's left top corner.
    pub(super) fn inside(&self, x: f32, y: f32) -> Pos2 {
        self.rect.min + vec2(x, y)
    }

    pub(super) fn titled(&self, ui: &Ui, title: &str) {
        self.face(ui);
        let room = self.rect.width() - 2.0 * INSET;
        self.words(ui, (self.inside(INSET, 17.0), Align2::LEFT_CENTER), text(title), bold(12.5), Tokens::current().text, room);
    }

    /// The parameter `id`: its name `label` over its value, and its knob to the right of them.
    pub(super) fn row(&mut self, ui: &mut Ui, id: &str, label: &str, row: &Row, look: impl FnOnce(Knob<'_>) -> Knob<'_>) {
        let Some(p) = self.info.param(id) else { return };
        let room = row.knob - row.radius - 10.0 - row.x;
        self.words(ui, (self.inside(row.x, row.y - 13.0), Align2::LEFT_CENTER), label, regular(11.5), Tokens::current().text, room);
        let value = Rect::from_min_size(self.inside(row.x, row.y - 1.0), vec2(row.field, 20.0));
        self.knob_of(ui, (p, label), self.inside(row.knob, row.y), row.radius, look, value);
    }

    pub(super) fn face(&self, ui: &Ui) {
        // A skin has drawn every panel by now, with its wear.
        if self.skin.is_some() {
            return;
        }
        let t = Tokens::current();
        let p = ui.painter();
        p.rect_filled(self.rect, 6.0, t.border);
        p.rect_filled(self.rect.shrink(1.0), 5.0, t.panel_bg2);
        p.hline(self.rect.shrink(6.0).x_range(), self.rect.top() + 1.5, Stroke::new(1.0, t.edge_light));
    }

    /// The font for words that are in `font` in the stock look.
    pub(super) fn font(&self, font: egui::FontId) -> egui::FontId {
        self.skin.map_or(font.clone(), |skin| skin.font(font))
    }

    /// Words at `at`, cut short at `width`. Returns where they end.
    pub(super) fn words(&self, ui: &Ui, (at, align): (Pos2, Align2), words: &str, font: egui::FontId, color: Color32, width: f32) -> f32 {
        line(ui, (at, align), words, self.font(font), color, width)
    }

    /// A caption under a knob.
    pub(super) fn caption(&self, ui: &Ui, at: Pos2, words: &str, width: f32) {
        self.words(ui, (at, Align2::CENTER_CENTER), text(words), regular(11.5), Tokens::current().text, width);
    }

    /// The parameter `id` as `knob` at `at` with its value in the box `field`.
    pub(super) fn knob(&mut self, ui: &mut Ui, id: &str, at: Pos2, radius: f32, look: impl FnOnce(Knob<'_>) -> Knob<'_>, field: Rect) {
        if let Some(p) = self.info.param(id) {
            self.knob_of(ui, (p, text(p.name)), at, radius, look, field);
        }
    }

    /// [`Self::knob`] for `p`, whose range may be a part of the parameter's own, called `name`.
    pub(super) fn knob_of(
        &mut self,
        ui: &mut Ui,
        (p, name): (&ParamInfo, &str),
        at: Pos2,
        radius: f32,
        look: impl FnOnce(Knob<'_>) -> Knob<'_>,
        field: Rect,
    ) {
        // A value past this range counts as its end, and shows as that.
        let v = p.clamp(self.value(p.id));
        let mut x = v;
        look(Knob::new(p, name, self.color, radius).lit(self.lit).skin(self.skin)).show(ui, at, &mut x);
        self.edit(ui, (p, name), [v, x], field);
    }

    /// The parameter `p`, called `name`, as `fader` with its cap's travel `length` long from `start`, and its value in the
    /// box `field`.
    pub(super) fn fader_of(
        &mut self,
        ui: &mut Ui,
        (p, name): (&ParamInfo, &str),
        (start, length): (Pos2, f32),
        look: impl FnOnce(Fader<'_>) -> Fader<'_>,
        field: Rect,
    ) {
        let v = p.clamp(self.value(p.id));
        let mut x = v;
        look(Fader::new(p, name, self.color).lit(self.lit).skin(self.skin)).show(ui, start, length, &mut x);
        self.edit(ui, (p, name), [v, x], field);
    }

    /// Whether the box `field` is being typed in.
    fn typing(ui: &Ui, field: Rect) -> bool {
        ui.memory(|m| m.focused()).and_then(|id| ui.ctx().read_response(id)).is_some_and(|r| field.contains(r.rect.center()))
    }

    pub(super) fn show_value(&self, ui: &Ui, field: Rect, value: &str) {
        value_box(ui.painter(), field, value, self.skin, self.left);
    }

    /// The insert's levels, left and right, going in (`which` 0) or coming out (1).
    pub(super) fn side_levels(&self, which: usize) -> [f32; 2] {
        let meter = self.app.meters.get(&self.at.tid);
        meter.and_then(|m| m.insert_levels.get(self.at.slot)?.get(which)).copied().unwrap_or_default()
    }

    /// `levels`, left and right, as bars at `columns` from the panel's left and from `top` down, with their scale between
    /// them. `label` is what the pair is called.
    pub(super) fn level_pair(&self, ui: &mut Ui, label: &str, levels: [f32; 2], (columns, top): ([f32; 2], f32)) {
        let t = Tokens::current();
        let bars = egui::Rangef::new(self.rect.top() + top, self.rect.bottom() - 34.0);
        let label = text(label);
        let names = [crate::localized_format!("{control}, left", control = label), crate::localized_format!("{control}, right", control = label)];
        let [left, right] = columns.map(|x| self.rect.left() + x);
        for (((x, level), name), word) in [left, right].into_iter().zip(levels).zip(&names).zip(["L", "R"]) {
            let (db, number) = level_text(level);
            let lit = 1.0 - level_place(db);
            level_bar(ui.painter(), x, bars, lit, |share| level_color(even(share), self.skin), false, self.skin);
            self.words(ui, (pos2(x, self.rect.bottom() - 16.0), Align2::CENTER_CENTER), text(word), bold(11.5), t.text, 20.0);
            level_node(ui, Rect::from_x_y_ranges(x - 9.0..=x + 9.0, bars.expand(4.0)), name, &number, db.max(LEVELS[LEVELS.len() - 1]));
        }
        for db in LEVELS {
            let (y, mark) = (egui::lerp(bars.min..=bars.max, level_place(db)), Stroke::new(1.0, t.text));
            ui.painter().hline(left + 9.5..=left + 12.0, y, mark);
            ui.painter().hline(right - 12.0..=right - 9.5, y, mark);
            // A little to the right, so the mark and the minus stay apart.
            ui.painter().text(pos2((left + right) / 2.0 + 1.0, y), Align2::CENTER_CENTER, minus(db), self.font(regular(10.0)), t.text);
        }
    }

    /// Applies what the control of `p` did, `x` against the value `v` it holds, and shows the value in the box `field`.
    fn edit(&mut self, ui: &mut Ui, (p, name): (&ParamInfo, &str), [v, x]: [f32; 2], field: Rect) {
        let instead = self.instead.take();
        if !ui.is_enabled() {
            let says = format!("{name}: {}", value_text(ui, p, v));
            let words = instead.unwrap_or_else(|| value_box_words(ui, p, v, field));
            return fixed_value(ui, field, [&says, &words], self.skin, self.left);
        }
        // The field itself shows while it has the focus, to type in; at rest the window draws its value.
        let typing = Self::typing(ui, field);
        // A child of its own takes no room in the window, so the panels stay as high as they are.
        let mut own = ui.new_child(egui::UiBuilder::new().max_rect(field));
        if !typing {
            own.set_opacity(0.0);
        }
        let shown = edit_param(self.app, &mut own, self.at, p, name, [v, x], Some(Some(field)));
        if !typing {
            let words = instead.unwrap_or_else(|| value_box_words(ui, p, shown, field));
            self.show_value(ui, field, &words);
        }
    }

    /// Sets `p`, a switch or a choice, as an undo step of its own; while an automation pass writes, as a part of the pass's.
    pub(super) fn set(&mut self, ui: &mut Ui, p: &ParamInfo, x: f32) {
        self.end_step(p);
        edit_param(self.app, ui, self.at, p, text(p.name), [self.value(p.id), x], None);
        self.end_step(p);
    }

    /// Ends the undo step that changes of `p` join. A step held by something else goes on.
    fn end_step(&mut self, p: &ParamInfo) {
        let own = format!("param:{}:{}:{}", self.at.tid.0, self.at.slot, p.id);
        if self.app.engine.merge_key() == Some(own.as_str()) {
            self.app.engine.end_merge();
        }
    }

    /// The choices of `p`, or its Off and On, side by side in `row`: words, or a number whose unit stands under the row.
    pub(super) fn segments(&mut self, ui: &mut Ui, p: &ParamInfo, row: Rect) {
        self.segments_or_lever(ui, p, row, row.left_center());
    }

    /// [`Self::segments`]; where a toggle is a lever, what it is set to stands at `word`.
    pub(super) fn segments_or_lever(&mut self, ui: &mut Ui, p: &ParamInfo, row: Rect, word: Pos2) {
        let t = Tokens::current();
        let now = self.value(p.id).round().max(0.0) as usize;
        let mut picked = None;
        let toggle = p.unit == Unit::Toggle;
        let choices = if toggle { &["Off", "On"] } else { p.choices };
        let last = choices.len().saturating_sub(1);
        let width = row.width() / choices.len().max(1) as f32;
        // In the Hardware look two choices are a lever between them, which points at the chosen one. A toggle's is up while it
        // is on, and stands at the end of the row, which starts with the word it is set to.
        let lever = self.skin.filter(|skin| skin.hardware && choices.len() == 2);
        let grip = if toggle { row.right_center() - vec2(29.0, 0.0) } else { row.center() - vec2(20.0, 0.0) };
        match self.skin {
            Some(skin) if lever.is_some() => skin.lever(ui.painter(), grip, (now == 0) != toggle),
            Some(skin) if skin.hardware => {
                ui.painter().rect_filled(row.expand(2.0), 4.0, Color32::from_gray(7));
            }
            Some(skin) if skin.flat => skin.row(ui.painter(), row, if self.lit { self.color } else { t.text_dim }),
            _ => {
                ui.painter().rect_filled(row.expand(1.0), 5.0, t.border);
            }
        }
        for (i, choice) in choices.iter().enumerate() {
            let cell = if lever.is_some() {
                let y = row.center().y;
                let across = if toggle { row.x_range() } else { (row.center().x - 40.0..=row.center().x + 40.0).into() };
                Rect::from_x_y_ranges(across, if (i == 0) != toggle { y - 17.0..=y } else { y..=y + 17.0 })
            } else {
                Rect::from_min_size(row.min + vec2(width * i as f32, 0.0), vec2(width, row.height()))
            };
            let id = ui.scope_id().with(("segment", p.id, i));
            let resp = ui.interact(cell, id, Sense::click());
            let on = i == now;
            // The name starts with what the segment shows.
            let name = format!("{}, {}", text(choice), text(p.name));
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, &name));
            if resp.gained_focus() {
                resp.scroll_to_me(None);
            }
            if resp.clicked() {
                // A click on the lever itself flips it, whichever end it is on.
                let grip = Rect::from_center_size(grip, vec2(24.0, 36.0));
                let flips = lever.is_some() && resp.interact_pointer_pos().is_some_and(|pos| grip.contains(pos));
                let choice = if flips { usize::from(now == 0) } else { i };
                // An Alt-click returns the choice to its default, as on the knobs.
                picked = Some(if ui.input(|i| i.modifiers.alt) { p.default } else { choice as f32 });
            }
            if lever.is_some() {
                // Two kinds both stand beside the lever, the chosen one bold. A toggle says only what it is set to.
                let font = if on { bold(11.5) } else { regular(11.5) };
                let (at, room) = if toggle { (word, grip.x - 12.0 - word.x) } else { (pos2(row.center().x, cell.center().y), 46.0) };
                if on || !toggle {
                    self.words(ui, (at, Align2::LEFT_CENTER), text(choice), font, t.text, room);
                }
                if resp.has_focus() {
                    focus_ring(ui.painter(), cell);
                }
                resp.on_hover_text(name);
                continue;
            }
            let end = |edge: bool| if edge { 4 } else { 1 };
            let corners = CornerRadius { nw: end(i == 0), sw: end(i == 0), ne: end(i == last), se: end(i == last) };
            self.segment_key(ui, (cell, corners), choice, on, resp.hovered());
            if resp.has_focus() {
                focus_ring(ui.painter(), cell);
            }
            resp.on_hover_text(name);
        }
        if let Some(x) = picked {
            self.set(ui, p, x);
        }
    }

    /// One key of [`Self::segments`] in `cell`, its corners rounded as `corners`.
    fn segment_key(&self, ui: &Ui, (cell, corners): (Rect, CornerRadius), choice: &str, on: bool, hovered: bool) {
        let t = Tokens::current();
        let fill = match (on, self.lit) {
            (true, true) => self.color,
            (true, false) => t.text_dim,
            _ if hovered => t.button_hi,
            _ => t.button,
        };
        let face = cell.shrink2(vec2(0.5, 0.0));
        // The Flat look paints only the chosen key.
        let flat = self.skin.is_some_and(|skin| skin.flat);
        if !flat {
            ui.painter().rect_filled(face, corners, fill);
        } else if on || hovered {
            ui.painter().rect_filled(cell, 4.0, fill);
        }
        let number = choice.split(' ').next().filter(|n| n.parse::<u8>().is_ok());
        let ink = match self.skin {
            Some(skin) if skin.hardware => skin.key(ui.painter(), (face, CornerRadius::same(2)), [on, self.lit], t.text),
            Some(skin) if skin.flat && !on => t.text,
            Some(skin) => {
                skin.sheen(ui.painter(), face, 2.0);
                t.text_on(fill)
            }
            None => t.text_on(fill),
        };
        self.words(
            ui,
            (cell.center(), Align2::CENTER_CENTER),
            number.unwrap_or(text(choice)),
            if on { bold(11.0) } else { regular(11.0) },
            ink,
            cell.width() - 4.0,
        );
    }

    /// A key in `rect`, lit in the panel's colour while it is `on`; `mark` draws what is on it in the ink it is given. In a
    /// `strip` it has that one's corners and no edge.
    fn key(
        &self,
        ui: &Ui,
        (id, role): (egui::Id, egui::Role),
        (rect, strip): (Rect, Option<CornerRadius>),
        name: &str,
        on: bool,
        mark: impl FnOnce(&Ui, Color32),
    ) -> egui::Response {
        let t = Tokens::current();
        let resp = ui.interact(rect, id, Sense::click());
        resp.widget_info(|| egui::WidgetInfo::selected(role, ui.is_enabled(), on, name));
        if resp.gained_focus() {
            resp.scroll_to_me(None);
        }
        let lift = if resp.hovered() { 0.08 } else { 0.0 };
        let fill = match (on, self.lit) {
            (true, true) => shade(self.color, lift),
            (true, false) => t.text_dim,
            _ if resp.hovered() => t.button_hi,
            _ => t.button,
        };
        let p = ui.painter();
        let corners = strip.unwrap_or(CornerRadius::same(4));
        // The Flat look has plain keys without an edge.
        let bare = strip.is_some() || self.skin.is_some_and(|skin| skin.flat);
        let edge = if bare { Stroke::NONE } else { Stroke::new(1.0, t.border) };
        let ink = match self.skin {
            Some(skin) if skin.hardware => {
                if strip.is_none() {
                    // A gap round the key, in the metal.
                    p.rect_filled(rect.expand(1.5), 4.0, Color32::from_gray(7));
                }
                skin.key(p, (rect, corners), [on, self.lit], t.text)
            }
            skin => {
                p.rect(rect, corners, fill, edge, StrokeKind::Inside);
                if let Some(skin) = skin {
                    skin.sheen(p, rect, corners);
                }
                t.text_on(fill)
            }
        };
        mark(ui, ink);
        show_focus_round(p, rect, corners, &resp);
        resp.on_hover_text(name)
    }

    /// A key that stays lit while `on`. Returns whether it was pressed.
    pub(super) fn lit_button(
        &self,
        ui: &Ui,
        salt: impl std::hash::Hash + std::fmt::Debug,
        rect: Rect,
        name: &str,
        on: bool,
        mark: impl FnOnce(&Ui, Color32),
    ) -> bool {
        self.key(ui, (ui.scope_id().with(("lit button", salt)), egui::Role::CheckBox), (rect, None), name, on, mark).clicked()
    }

    /// The toggle `p` as a key in `rect` that says `word`; `name` starts with the word.
    pub(super) fn toggle_key(&mut self, ui: &mut Ui, p: &ParamInfo, rect: Rect, [word, name]: [&str; 2]) {
        let on = self.value(p.id) >= 0.5;
        let skin = self.skin;
        self.lit_toggle(ui, p, rect, name, |ui, ink| key_word(ui, rect, word, on, ink, skin));
    }

    /// [`Self::lit_button`] for the toggle `p`; an Alt-click returns it to its default, as on the knobs.
    pub(super) fn lit_toggle(&mut self, ui: &mut Ui, p: &ParamInfo, rect: Rect, name: &str, mark: impl FnOnce(&Ui, Color32)) {
        let on = self.value(p.id) >= 0.5;
        // Where it stands tells apart two buttons of one switch.
        let place = (p.id, rect.min.x.to_bits());
        if self.lit_button(ui, place, rect, name, on, mark) {
            let next = if on { 0.0 } else { 1.0 };
            self.set(ui, p, if ui.input(|i| i.modifiers.alt) { p.default } else { next });
        }
    }

    /// The choices of `p`, which belongs to `of`, each a key in its own one of `cells`.
    pub(super) fn choice_keys(&mut self, ui: &mut Ui, p: &ParamInfo, of: &str, cells: &[Rect]) {
        let now = self.value(p.id).round().max(0.0) as usize;
        let mut picked = None;
        for (i, (choice, cell)) in p.choices.iter().zip(cells).enumerate() {
            let id = ui.scope_id().with(("segment", p.id, i));
            let name = format!("{}, {of}", text(choice));
            let (on, skin) = (i == now, self.skin);
            let mark = |ui: &Ui, ink| key_word(ui, *cell, text(choice), on, ink, skin);
            if self.key(ui, (id, egui::Role::RadioButton), (*cell, None), &name, on, mark).clicked() {
                picked = Some(if ui.input(|i| i.modifiers.alt) { p.default } else { i as f32 });
            }
        }
        if let Some(x) = picked {
            self.set(ui, p, x);
        }
    }

    /// The choices of `p`, which belongs to `of`, as one strip in `rect`, since one of them is on at a time: keys joined side
    /// by side, only its outer ends round. A longer word gets a wider key.
    pub(super) fn choice_strip(&mut self, ui: &mut Ui, p: &ParamInfo, of: &str, rect: Rect) {
        let t = Tokens::current();
        // The Flat look has plain keys without an edge.
        match self.skin {
            Some(skin) if skin.flat => {}
            Some(skin) if skin.hardware => _ = ui.painter().rect_filled(rect.expand(1.5), STRIP + 1, Color32::from_gray(7)),
            _ => _ = ui.painter().rect_filled(rect.expand(1.0), STRIP + 1, t.border),
        }
        let wide = |word: &str| ui.painter().layout_no_wrap(text(word).to_owned(), bold(11.0), t.text).size().x;
        let words: Vec<f32> = p.choices.iter().map(|word| wide(word)).collect();
        let spare = (rect.width() - words.iter().sum::<f32>()) / words.len().max(1) as f32;
        let mut left = rect.left();
        let last = words.len().saturating_sub(1);
        let cells: Vec<(Rect, CornerRadius)> = words
            .iter()
            .enumerate()
            .map(|(i, word)| {
                let from = left;
                left += (word + spare).max(1.0);
                // A line of what is under the strip shows between two keys.
                let to = if i < last { left - 1.0 } else { rect.right() };
                let [west, east] = [i == 0, i == last].map(|end| if end { STRIP } else { 0 });
                (Rect::from_x_y_ranges(from..=to, rect.y_range()), CornerRadius { nw: west, sw: west, ne: east, se: east })
            })
            .collect();
        let now = self.value(p.id).round().max(0.0) as usize;
        let mut picked = None;
        for (i, (choice, cell)) in p.choices.iter().zip(&cells).enumerate() {
            let id = ui.scope_id().with(("segment", p.id, i));
            let name = format!("{}, {of}", text(choice));
            let word = |ui: &Ui, ink: Color32| {
                let font = if i == now { bold(11.0) } else { regular(11.0) };
                line(ui, (cell.0.center(), Align2::CENTER_CENTER), text(choice), self.font(font), ink, cell.0.width() - 4.0);
            };
            if self.key(ui, (id, egui::Role::RadioButton), (cell.0, Some(cell.1)), &name, i == now, word).clicked() {
                picked = Some(if ui.input(|i| i.modifiers.alt) { p.default } else { i as f32 });
            }
        }
        if let Some(x) = picked {
            self.set(ui, p, x);
        }
    }

    /// The switch of the toggle `p`, called `name`, in a round well at `at`, its mark drawn by `mark` in the ink it is given. A
    /// `lamp` is a lamp instead in the Hardware look.
    pub(super) fn switch(
        &mut self,
        ui: &mut Ui,
        p: &ParamInfo,
        name: &str,
        (at, lamp): (Pos2, bool),
        [well, ink]: [Color32; 2],
        mark: impl FnOnce(&egui::Painter, Stroke),
    ) {
        let on = self.value(p.id) >= 0.5;
        let id = ui.scope_id().with(("switch", p.id));
        let resp = ui.interact(Rect::from_center_size(at, Vec2::splat(24.0)), id, Sense::click());
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, name));
        if resp.gained_focus() {
            resp.scroll_to_me(None);
        }
        let t = Tokens::current();
        let painter = ui.painter();
        if let Some(skin) = self.skin.filter(|skin| skin.hardware && lamp) {
            skin.lamp(painter, at, on);
        } else if self.skin.is_some_and(|skin| skin.flat) {
            // On the bare panel. A mark without a colour of its own gets a filled disc behind it while it is on, so that is
            // told by more than colour.
            let ink = match (lamp, on) {
                (true, _) => ink,
                (false, true) => {
                    painter.circle_filled(at, 8.5, t.eq_bands[4]);
                    t.text_on(t.eq_bands[4])
                }
                (false, false) => t.text,
            };
            mark(painter, Stroke::new(2.0, ink));
        } else {
            painter.circle(at, 8.5, if resp.hovered() { shade(well, 0.12) } else { well }, Stroke::new(1.0, t.border));
            mark(painter, Stroke::new(1.7, ink));
        }
        if resp.has_focus() {
            painter.rect_stroke(Rect::from_center_size(at, Vec2::splat(19.0)), 9.5, Stroke::new(1.5, t.text), StrokeKind::Outside);
        }
        if resp.clicked() {
            let x = if ui.input(|i| i.modifiers.alt) {
                p.default
            } else if on {
                0.0
            } else {
                1.0
            };
            self.set(ui, p, x);
        }
        let hint = format!("{name}: {}", text(if on { "On" } else { "Off" }));
        resp.on_hover_text(hint);
    }

    /// The switch `p` called `name`, a power mark in the panel's colour while it is on.
    pub(super) fn power(&mut self, ui: &mut Ui, p: &ParamInfo, name: &str, at: Pos2) {
        let t = Tokens::current();
        let ink = if self.lit { self.color } else { t.text_dim };
        self.switch(ui, p, name, (at, true), [if is_light() { t.slot_face[0] } else { t.slot_bg }, ink], |painter, stroke| {
            // Open at the top, where the stem stands.
            let round =
                (0..=20).map(|i| at + 4.4 * Vec2::angled(-std::f32::consts::FRAC_PI_2 + 0.7 + i as f32 / 20.0 * (std::f32::consts::TAU - 1.4)));
            painter.add(egui::Shape::line(round.collect(), stroke));
            painter.line_segment([at - vec2(0.0, 5.4), at - vec2(0.0, 0.6)], stroke);
        });
    }
}

/// A level's dB as its number shows it, so the bar, the number and a screen reader agree, and that number.
pub(super) fn level_text(level: f32) -> (f32, String) {
    let db = if level > 0.0 { (20.0 * level.log10() * 10.0).round() / 10.0 } else { f32::NEG_INFINITY };
    // Without a minus before a zero.
    let db = if db == 0.0 { 0.0 } else { db };
    (db, if db.is_finite() { format!("{db:.1}") } else { "−∞".to_owned() })
}

/// A whole number on a scale, with a true minus sign.
pub(super) fn minus(db: f32) -> String {
    if db < 0.0 { format!("−{}", -db) } else { format!("{db}") }
}

/// The marks of the scale between two sides' levels, dB, equally far apart.
const LEVELS: [f32; 10] = [0.0, -3.0, -6.0, -12.0, -18.0, -24.0, -36.0, -48.0, -60.0, -96.0];

/// How far down that scale a level stands: 0 at the top, 1 at the bottom.
fn level_place(db: f32) -> f32 {
    let steps = (LEVELS.len() - 1) as f32;
    let step = LEVELS.windows(2).enumerate().find(|(_, pair)| db >= pair[1]);
    step.map_or(1.0, |(i, pair)| ((i as f32 + (pair[0] - db) / (pair[0] - pair[1])) / steps).max(0.0))
}

/// How far up the even scale of [`level_color`], 60 dB high, the level stands that is `share` of the way up that one.
fn even(share: f32) -> f32 {
    let down = (1.0 - share.clamp(0.0, 1.0)) * (LEVELS.len() - 1) as f32;
    let step = LEVELS.windows(2).nth(down as usize);
    step.map_or(0.0, |pair| 1.0 + egui::lerp(pair[0]..=pair[1], down.fract()) / 60.0)
}

/// The colour of a level's bar at `share` of its height. A skin's bars stand in dark wells in every theme.
pub(super) fn level_color(share: f32, skin: Option<&Skin>) -> Color32 {
    let bands = if skin.is_some_and(|skin| !skin.flat) { Tokens::DARK.eq_bands } else { Tokens::current().eq_bands };
    match share {
        s if s > 0.95 => bands[5],
        s if s > 0.8 => bands[4],
        _ => bands[0],
    }
}

/// The level drawn in `area` as a screen reader hears it.
pub(super) fn level_node(ui: &Ui, area: Rect, name: &str, number: &str, db: f32) {
    let resp = ui.interact(area, ui.scope_id().with(("level", name)), Sense::hover());
    resp.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Meter, true, name);
        info.value = Some(f64::from(db));
        info
    });
    ui.ctx().accesskit_node_builder(resp.id, |node| node.set_value(format!("{number} dB")));
}

/// A bar of segments in a well centred on `x`, lit for the share `lit` of its length. `color` gives a segment's colour
/// from how far along the bar it is; the bar starts at the bottom, or at the top with `down`.
pub(super) fn level_bar(
    painter: &egui::Painter,
    x: f32,
    bars: egui::Rangef,
    lit: f32,
    color: impl Fn(f32) -> Color32,
    down: bool,
    skin: Option<&Skin>,
) {
    let t = Tokens::current();
    if skin.is_some_and(|skin| skin.flat) {
        // One piece in one colour.
        let well = Rect::from_x_y_ranges(x - 8.0..=x + 8.0, bars.expand(3.0));
        painter.rect_filled(well, 3.0, t.button);
        let long = well.height() * lit.clamp(0.0, 1.0);
        if long > 1.0 {
            let bar = if down { well.with_max_y(well.top() + long) } else { well.with_min_y(well.bottom() - long) };
            painter.rect_filled(bar, 3.0, color(0.0));
        }
        return;
    }
    if let Some(skin) = skin {
        skin.well(painter, skin::well_of(x, bars));
    } else {
        let well = Rect::from_x_y_ranges(x - 8.0..=x + 8.0, bars.expand(3.0));
        painter.rect(well, 3.0, t.slot_bg, Stroke::new(1.0, t.border), StrokeKind::Inside);
    }
    let step = bars.span() / f32::from(SEGMENTS);
    for i in 0..SEGMENTS {
        let along = (f32::from(i) + 0.5) / f32::from(SEGMENTS);
        let share = if down { along } else { 1.0 - along };
        let color = (share <= lit).then(|| color(share));
        if let Some(color) = skin.map_or(color, |skin| Some(skin.level(color, down))) {
            let top = bars.min + step * f32::from(i) + 0.5;
            painter.rect_filled(Rect::from_min_size(pos2(x - 5.0, top), vec2(10.0, step - 1.2)), 0.0, color);
        }
    }
}
