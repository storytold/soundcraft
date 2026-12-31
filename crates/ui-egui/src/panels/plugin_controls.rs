//! The controls a built-in plugin's own window is made of: panels with knobs, value boxes, choices and switches. Every
//! control edits its parameter as a row of the parameter list does.

use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};
use soundcraft_dsp::{ParamInfo, PluginInfo};

use super::plugins::{ParamAt, edit_param, value_text};
use super::{SoundApp, Tokens, Ui, bold, regular};
use crate::knob::Knob;
use crate::localization::text;
use crate::skin::Skin;
use crate::theme::{is_light, mono};
use crate::widgets::{focus_ring, shade};

/// The parameter values a window shows.
pub(super) type Values = std::collections::BTreeMap<String, f32>;

/// The box a value stands in, number and unit together, as `skin` or the theme draws it. The Flat look has no box.
fn value_box(p: &egui::Painter, rect: Rect, value: &str, skin: Option<&Skin>) {
    match skin {
        Some(skin) if skin.flat => return skin.words(p, rect, value),
        Some(skin) => return skin.reading(p, rect, value),
        None => {}
    }
    let t = Tokens::current();
    p.rect(rect, 3.0, t.slot_bg, Stroke::new(1.0, t.button_border), StrokeKind::Inside);
    p.with_clip_rect(rect.intersect(p.clip_rect())).text(rect.center(), Align2::CENTER_CENTER, value, mono(11.0), t.text);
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
}

impl Panel<'_> {
    pub(super) fn value(&self, id: &str) -> f32 {
        self.params.get(id).copied().or_else(|| self.info.param(id).map(|p| p.default)).unwrap_or(0.0)
    }

    /// A point `x` from the panel's middle and `y` below its top.
    pub(super) fn spot(&self, x: f32, y: f32) -> Pos2 {
        pos2(self.rect.center().x + x, self.rect.top() + y)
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

    /// Words centred at `at`, cut short at `width`.
    pub(super) fn words(&self, ui: &Ui, (at, align): (Pos2, Align2), words: &str, font: egui::FontId, color: Color32, width: f32) {
        let mut job = egui::text::LayoutJob::simple_singleline(words.to_owned(), self.font(font), color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(1.0));
        let galley = ui.painter().layout_job(job);
        let rect = align.anchor_size(at, galley.size());
        ui.painter().galley(rect.min, galley, color);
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

    /// Whether the box `field` is being typed in.
    fn typing(ui: &Ui, field: Rect) -> bool {
        ui.memory(|m| m.focused()).and_then(|id| ui.ctx().read_response(id)).is_some_and(|r| field.contains(r.rect.center()))
    }

    /// Applies what the control of `p` did, `x` against the value `v` it holds, and shows the value in the box `field`.
    fn edit(&mut self, ui: &mut Ui, (p, name): (&ParamInfo, &str), [v, x]: [f32; 2], field: Rect) {
        // The field itself shows while it has the focus, to type in; at rest the window draws its value.
        let typing = Self::typing(ui, field);
        // A child of its own takes no room in the window, so the panels stay as high as they are.
        let mut own = ui.new_child(egui::UiBuilder::new().max_rect(field));
        if !typing {
            own.set_opacity(0.0);
        }
        let shown = edit_param(self.app, &mut own, self.at, p, name, [v, x], Some(Some(field)));
        if !typing {
            value_box(ui.painter(), field, &value_text(ui, p, shown), self.skin);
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

    /// The choices of `p` side by side in `row`: words, or a number whose unit stands under the row.
    pub(super) fn segments(&mut self, ui: &mut Ui, p: &ParamInfo, row: Rect) {
        let t = Tokens::current();
        let now = self.value(p.id).round().max(0.0) as usize;
        let mut picked = None;
        let last = p.choices.len().saturating_sub(1);
        let width = row.width() / p.choices.len().max(1) as f32;
        // In the Hardware look two choices are a lever between them, which points at the chosen one.
        let lever = self.skin.filter(|skin| skin.hardware && p.choices.len() == 2);
        let grip = row.center() - vec2(20.0, 0.0);
        match self.skin {
            Some(skin) if lever.is_some() => skin.lever(ui.painter(), grip, now == 0),
            Some(skin) if skin.hardware => {
                ui.painter().rect_filled(row.expand(2.0), 4.0, Color32::from_gray(7));
            }
            Some(skin) if skin.flat => skin.row(ui.painter(), row, if self.lit { self.color } else { t.text_dim }),
            _ => {
                ui.painter().rect_filled(row.expand(1.0), 5.0, t.border);
            }
        }
        for (i, choice) in p.choices.iter().enumerate() {
            let cell = if lever.is_some() {
                let y = row.center().y;
                Rect::from_x_y_ranges(row.center().x - 40.0..=row.center().x + 40.0, if i == 0 { y - 17.0..=y } else { y..=y + 17.0 })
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
                // Both stand beside the lever, the chosen one bold.
                let font = if on { bold(11.5) } else { regular(11.5) };
                self.words(ui, (pos2(row.center().x, cell.center().y), Align2::LEFT_CENTER), text(choice), font, t.text, 46.0);
                if resp.has_focus() {
                    focus_ring(ui.painter(), cell);
                }
                resp.on_hover_text(name);
                continue;
            }
            let end = |edge: bool| if edge { 4 } else { 1 };
            let corners = CornerRadius { nw: end(i == 0), sw: end(i == 0), ne: end(i == last), se: end(i == last) };
            let fill = match (on, self.lit) {
                (true, true) => self.color,
                (true, false) => t.text_dim,
                _ if resp.hovered() => t.button_hi,
                _ => t.button,
            };
            let face = cell.shrink2(vec2(0.5, 0.0));
            // The Flat look paints only the chosen key.
            let flat = self.skin.is_some_and(|skin| skin.flat);
            if !flat {
                ui.painter().rect_filled(face, corners, fill);
            } else if on || resp.hovered() {
                ui.painter().rect_filled(cell, 4.0, fill);
            }
            let number = choice.split(' ').next().filter(|n| n.parse::<u8>().is_ok());
            let ink = match self.skin {
                Some(skin) if skin.hardware => skin.key(ui.painter(), face, [on, self.lit], t.text),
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
                width - 4.0,
            );
            if on {
                // A line under the words: the choice is told by more than its colour.
                let under = cell.center().x - 6.0..=cell.center().x + 6.0;
                ui.painter().hline(under, cell.bottom() - 3.0, Stroke::new(1.5, ink));
            }
            if resp.has_focus() {
                focus_ring(ui.painter(), cell);
            }
            resp.on_hover_text(name);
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
