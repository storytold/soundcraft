//! Valvra's window, the preamp of a mixer strip: the circuit and its drive, what it does to the sound (harmonics and the iron
//! of its output transformer), each stage of the chain, the analogue engine after it, and the levels. The same dark chassis
//! and glow in every theme, as Valvra has.
//!
//! Every change goes through `mix.insert_param` and `mix.preamp`, so it undoes, automates and scripts like any edit.

use crate::SoundApp;
use crate::localization::text as tr;
use crate::theme::{bold, mono, regular};
use crate::widgets::{icon_button, rounded_vgradient, show_focus};
use egui::{Align2, Color32, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::{Value, json};
use soundcraft_dsp::ParamInfo;
use soundcraft_dsp::plugins::valvra::{INFO, Live, MODES, Meters, PRESETS, SCOPE, live};
use soundcraft_model::{Insert, PREAMP_SLOT, TrackId};

pub(super) const SIZE: egui::Vec2 = vec2(900.0, 640.0);
const GLOW: Color32 = Color32::from_rgb(255, 140, 26);
const INK: Color32 = Color32::from_rgb(236, 230, 220);
const DIM: Color32 = Color32::from_rgb(160, 152, 140);
const PANEL: Color32 = Color32::from_rgb(20, 20, 23);
const GOOD: Color32 = Color32::from_rgb(105, 210, 130);

fn white(alpha: f32) -> Color32 {
    Color32::from_white_alpha((alpha * 255.0) as u8)
}

struct Cx<'a> {
    tid: TrackId,
    slot: usize,
    ins: &'a Insert,
    live: Option<std::sync::Arc<Live>>,
}

impl Cx<'_> {
    fn v(&self, id: &str) -> f32 {
        self.ins.params.get(id).copied().or_else(|| INFO.param(id).map(|p| p.default)).unwrap_or(0.0)
    }

    fn at(&self, id: &str) -> usize {
        self.v(id).round().max(0.0) as usize
    }

    fn meters(&self) -> Option<Meters> {
        self.live.as_ref().map(|l| l.meters())
    }
}

fn set(app: &mut SoundApp, cx: &Cx<'_>, id: &str, value: f32) {
    let p = json!({"track": cx.tid.0, "slot": cx.slot, "param": id, "value": value});
    if let Err(e) = app.engine.execute_merged("mix.insert_param", &p, &format!("valvra:{}:{id}", cx.tid.0)) {
        app.ui.say(crate::localization::error_text(&e.to_string()));
    }
}

fn preamp(app: &mut SoundApp, change: Value) {
    if let Err(e) = app.run("mix.preamp", change) {
        app.ui.say(crate::localization::error_text(&e));
    }
}

/// The controls and menus in the chassis' colours, whatever the theme.
pub(super) fn dress(ui: &mut Ui) {
    let v = ui.visuals_mut();
    v.override_text_color = Some(INK);
    v.extreme_bg_color = Color32::from_rgb(10, 10, 12);
    v.selection.bg_fill = GLOW.gamma_multiply(0.45);
    v.selection.stroke = Stroke::new(1.0, INK);
    v.window_fill = Color32::from_rgb(28, 27, 30);
    v.panel_fill = v.window_fill;
    for (w, fill) in [
        (&mut v.widgets.inactive, Color32::from_rgb(38, 37, 41)),
        (&mut v.widgets.hovered, Color32::from_rgb(54, 50, 50)),
        (&mut v.widgets.active, Color32::from_rgb(80, 56, 36)),
        (&mut v.widgets.open, Color32::from_rgb(54, 50, 50)),
    ] {
        (w.bg_fill, w.weak_bg_fill) = (fill, fill);
        w.bg_stroke = Stroke::new(1.0, white(0.12));
        w.fg_stroke = Stroke::new(1.0, INK);
    }
}

pub(super) fn show(app: &mut SoundApp, ui: &mut Ui, tid: TrackId, slot: usize, ins: &Insert) {
    let cx = Cx { tid, slot, ins, live: live(tid.0) };
    egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| {
        dress(ui);
        let (r, _) = ui.allocate_exact_size(SIZE, Sense::hover());
        rounded_vgradient(ui.painter(), r, 8.0, Color32::from_rgb(40, 38, 40), Color32::from_rgb(24, 23, 26));
        let r = r.shrink(12.0);
        header(app, ui, &cx, r.with_max_y(r.top() + 40.0));
        modes(app, ui, &cx, Rect::from_min_size(r.min + vec2(0.0, 48.0), vec2(r.width(), 64.0)));
        let main = Rect::from_min_size(r.min + vec2(0.0, 120.0), vec2(r.width(), 150.0));
        knobs(app, ui, &cx, main.with_max_x(main.left() + 440.0));
        harmonics(ui, &cx, Rect::from_min_max(pos2(main.left() + 450.0, main.top()), pos2(main.right() - 170.0, main.bottom())));
        iron(ui, &cx, main.with_min_x(main.right() - 160.0));
        chain(app, ui, &cx, Rect::from_min_size(r.min + vec2(0.0, 280.0), vec2(r.width(), 170.0)));
        let low = Rect::from_min_max(r.min + vec2(0.0, 460.0), r.max);
        engine(app, ui, &cx, low.with_max_x(low.left() + 280.0));
        level(app, ui, &cx, Rect::from_min_max(pos2(low.left() + 290.0, low.top()), pos2(low.left() + 590.0, low.bottom())));
        unit(app, ui, &cx, low.with_min_x(low.left() + 600.0));
    });
    if cx.live.is_some() {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
    }
}

/// A section with its title; the room inside.
fn panel(ui: &Ui, r: Rect, title: &str) -> Rect {
    let p = ui.painter();
    p.rect(r, 5.0, PANEL, Stroke::new(1.0, white(0.07)), StrokeKind::Inside);
    p.text(r.min + vec2(9.0, 11.0), Align2::LEFT_CENTER, tr(title), bold(11.0), GLOW);
    Rect::from_min_max(r.min + vec2(9.0, 21.0), r.max - vec2(9.0, 7.0))
}

pub(super) fn within(ui: &mut Ui, r: Rect) -> Ui {
    ui.new_child(egui::UiBuilder::new().max_rect(r))
}

fn header(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, r: Rect) {
    let on = cx.ins.active && !cx.ins.bypass;
    let track = app.engine.session().track(cx.tid).map(|t| t.name.clone()).unwrap_or_default();
    let mut key = within(ui, Rect::from_min_size(r.min + vec2(2.0, 5.0), vec2(30.0, 30.0)));
    let name = crate::localized_format!("Preamp of {track}", track = track);
    if icon_button(&mut key, vec2(30.0, 30.0), "power", on, &name).on_hover_text(tr("Turns the preamp on or off")).clicked() {
        if cx.slot == PREAMP_SLOT {
            preamp(app, json!({"track": cx.tid.0, "on": !on}));
        } else {
            let _ = app.run("mix.insert_bypass", json!({"track": cx.tid.0, "slot": cx.slot}));
        }
    }
    let p = ui.painter();
    p.text(r.min + vec2(44.0, 14.0), Align2::LEFT_CENTER, tr("PREAMP"), bold(19.0), if on { GLOW } else { DIM });
    let state = if on { track } else { format!("{track}  ·  {}", tr("off: the sound goes past it")) };
    p.text(r.min + vec2(44.0, 32.0), Align2::LEFT_CENTER, state, regular(11.0), DIM);
    let mut ui = within(ui, Rect::from_min_max(pos2(r.right() - 430.0, r.top() + 7.0), pos2(r.right(), r.top() + 33.0)));
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if cx.slot == PREAMP_SLOT {
            ui.menu_button(tr("Copy to..."), |ui| copy_menu(app, ui, cx));
        }
        let shown = if cx.ins.preset.starts_with('<') { tr("Presets").to_owned() } else { tr(&cx.ins.preset).to_owned() };
        ui.menu_button(shown, |ui| presets(app, ui, cx));
        quality(app, ui, cx);
    });
}

fn quality(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>) {
    let tip = tr("How finely it is worked out: each step up doubles the work of the processor. Low adds no delay.");
    combo(app, ui, cx, ("quality", "Quality"), 150.0).on_hover_text(tip);
}

fn presets(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>) {
    let mut group = "";
    for p in &PRESETS {
        if p.group != group {
            if !group.is_empty() {
                ui.separator();
            }
            group = p.group;
            ui.label(egui::RichText::new(tr(group)).color(DIM));
        }
        let ours = cx.slot == PREAMP_SLOT;
        if ui.add_enabled(ours, egui::Button::selectable(cx.ins.preset == p.name, tr(p.name))).clicked() {
            preamp(app, json!({"track": cx.tid.0, "preset": p.name}));
            ui.close();
        }
    }
}

fn copy_menu(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>) {
    let s = app.engine.session();
    let takes = |t: &soundcraft_model::Track| t.id != cx.tid && soundcraft_engine::cmd::preamp::takes_one(t);
    let all: Vec<(TrackId, String)> = s.tracks.iter().filter(|t| takes(t)).map(|t| (t.id, t.name.clone())).collect();
    let selected: Vec<u64> = all.iter().filter(|(id, _)| s.edit.selected_tracks.contains(id)).map(|(id, _)| id.0).collect();
    let mut to = None;
    if ui.add_enabled(!selected.is_empty(), egui::Button::new(tr("Selected Tracks"))).clicked() {
        to = Some(selected);
    }
    if ui.add_enabled(!all.is_empty(), egui::Button::new(tr("All Tracks"))).clicked() {
        to = Some(all.iter().map(|(id, _)| id.0).collect());
    }
    ui.separator();
    egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
        for (id, name) in &all {
            if ui.button(name).clicked() {
                to = Some(vec![id.0]);
            }
        }
    });
    if let Some(tracks) = to {
        let on = cx.ins.active && !cx.ins.bypass;
        preamp(app, json!({"tracks": tracks, "copy_from": cx.tid.0, "on": on}));
        ui.close();
    }
}

/// A choice from a list, named after its parameter.
fn combo(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, (id, name): (&str, &str), width: f32) -> egui::Response {
    let choices = INFO.param(id).map_or(&[][..], |p| p.choices);
    let now = cx.at(id);
    let mut picked = None;
    let shown = tr(choices.get(now).copied().unwrap_or_default());
    let menu = egui::ComboBox::from_id_salt(("valvra", id)).width(width).selected_text(shown).truncate().show_ui(ui, |ui| {
        for (i, c) in choices.iter().enumerate() {
            if ui.selectable_label(i == now, tr(c)).clicked() {
                picked = Some(i);
            }
        }
    });
    if let Some(i) = picked.filter(|i| *i != now) {
        set(app, cx, id, i as f32);
        app.engine.end_merge();
    }
    menu.response.accessible_name(tr(name))
}

/// A list with its name above it.
fn list(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, (id, name): (&str, &str), r: Rect) {
    ui.painter().text(r.min + vec2(1.0, 5.0), Align2::LEFT_CENTER, tr(name), regular(10.0), DIM);
    let mut ui = within(ui, Rect::from_min_max(r.min + vec2(0.0, 12.0), r.max));
    combo(app, &mut ui, cx, (id, name), r.width());
}

fn modes(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, r: Rect) {
    let now = cx.at("mode");
    let wide = (r.width() - 32.0) / MODES.len() as f32;
    let about = ["Broadcast warmth", "Output stage of a console", "Distortion", "Transformer DI", "Single-ended triode"];
    for (i, (name, about)) in MODES.iter().zip(about).enumerate() {
        let at = Rect::from_min_size(pos2(r.left() + i as f32 * (wide + 8.0), r.top()), vec2(wide, r.height()));
        let resp = ui.interact(at, ui.scope_id().with(("valvra_mode", i)), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, i == now, *name));
        let p = ui.painter();
        let lit = i == now;
        let edge = if lit { GLOW } else { white(if resp.hovered() { 0.25 } else { 0.08 }) };
        p.rect(at, 6.0, if lit { Color32::from_rgb(46, 34, 24) } else { PANEL }, Stroke::new(1.0, edge), StrokeKind::Inside);
        let heat = if lit { cx.meters().map_or(0.6, |m| 0.5 + 0.5 * ((m.input_db + 48.0) / 36.0).clamp(0.0, 1.0)) } else { 0.0 };
        tube(p, Rect::from_min_size(at.min + vec2(10.0, 8.0), vec2(26.0, 48.0)), heat);
        p.text(at.min + vec2(46.0, 24.0), Align2::LEFT_CENTER, *name, bold(12.5), if lit { INK } else { DIM });
        p.text(at.min + vec2(46.0, 42.0), Align2::LEFT_CENTER, tr(about), regular(10.0), DIM);
        show_focus(p, at, &resp);
        if resp.clicked() && !lit {
            set(app, cx, "mode", i as f32);
            app.engine.end_merge();
        }
    }
}

/// A tube, with its heater as bright as `heat`.
fn tube(p: &egui::Painter, r: Rect, heat: f32) {
    let glass = r.with_max_y(r.bottom() - 7.0);
    p.rect(glass, 11.0, white(0.05), Stroke::new(1.0, white(0.28)), StrokeKind::Inside);
    let plate = Rect::from_center_size(glass.center() + vec2(0.0, 3.0), vec2(12.0, 22.0));
    if heat > 0.0 {
        for k in 0..5 {
            p.circle_filled(plate.center(), 6.0 + 3.0 * k as f32, GLOW.gamma_multiply(0.10 * heat));
        }
        p.rect_filled(Rect::from_center_size(plate.center(), vec2(3.0, 18.0)), 1.5, GLOW.gamma_multiply(heat));
    }
    p.rect_stroke(plate, 1.0, Stroke::new(1.0, white(0.35)), StrokeKind::Inside);
    p.rect_filled(r.with_min_y(r.bottom() - 7.0).shrink2(vec2(4.0, 0.0)), 1.5, Color32::from_rgb(70, 66, 62));
}

/// A value as it is read and typed.
fn shown(p: &ParamInfo, v: f32) -> String {
    match p.id {
        "mix" | "realism" | "engine_amount" | "engine_mix" => format!("{:.0} %", v * 100.0),
        "drive" => format!("{:.0} %", v / 3.0 * 100.0),
        "cv_bias" | "bias1" | "bias2" | "bias3" | "bias4" => format!("{v:+.2} V"),
        "ceiling" => format!("{v:.1} dB"),
        "lookahead" => format!("{v:.1} ms"),
        _ => format!("{v:+.1} dB"),
    }
}

/// How many of the shown units one of the parameter's is.
fn scale(id: &str) -> f64 {
    match id {
        "mix" | "realism" | "engine_amount" | "engine_mix" => 100.0,
        "drive" => 100.0 / 3.0,
        _ => 1.0,
    }
}

/// Drive turns finer near nothing, as Valvra has it.
fn travel(p: &ParamInfo, v: f32) -> f32 {
    if p.id == "drive" { (v / p.max).max(0.0).sqrt() } else { p.to_normalized(v) }
}

fn from_travel(p: &ParamInfo, at: f32) -> f32 {
    if p.id == "drive" { at * at * p.max } else { p.from_normalized(at) }
}

/// A knob with its name above and its value below, which is typed too.
fn knob(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, (id, name, tip): (&str, &str, &str), r: Rect) {
    let Some(p) = INFO.param(id) else { return };
    let name = tr(name);
    ui.painter().text(pos2(r.center().x, r.top() + 6.0), Align2::CENTER_CENTER, name, regular(10.5), DIM);
    let side = (r.height() - 32.0).min(r.width() - 4.0);
    let round = Rect::from_center_size(pos2(r.center().x, r.top() + 14.0 + side * 0.5), egui::Vec2::splat(side));
    let resp = ui.interact(round, ui.scope_id().with(("valvra_knob", id)), Sense::click_and_drag());
    let v = cx.v(id);
    resp.widget_info(|| egui::WidgetInfo::slider(true, f64::from(v), name));
    crate::widgets::say_value(&resp, || shown(p, v));
    let mut x = turned(ui, p, &resp, v);
    face(ui.painter(), round, travel(p, x), GLOW);
    show_focus(ui.painter(), round, &resp);
    let field = Rect::from_center_size(pos2(r.center().x, r.bottom() - 8.0), vec2(r.width().min(66.0), 16.0));
    let mut typed = f64::from(x) * scale(id);
    let k = scale(id);
    let unit = match shown(p, x).rsplit_once(' ') {
        Some((_, unit)) => format!(" {unit}"),
        None => String::new(),
    };
    let digits = if k > 1.0 {
        0
    } else if unit == " V" {
        2
    } else {
        1
    };
    let drag = egui::DragValue::new(&mut typed)
        .range(f64::from(p.min) * k..=f64::from(p.max) * k)
        .speed(f64::from(p.max - p.min) * k * 0.003)
        .suffix(unit)
        .max_decimals(digits)
        .min_decimals(digits);
    let mut c = within(ui, field);
    let value = c.add_sized(field.size(), drag).accessible_name(crate::localized_format!("{name}, value", name = name));
    if value.changed() {
        x = p.clamp((typed / k) as f32);
    }
    if x != v {
        set(app, cx, id, x);
    }
    if resp.drag_stopped() || resp.double_clicked() || resp.lost_focus() || value.drag_stopped() || value.lost_focus() {
        app.engine.end_merge();
    }
    if !tip.is_empty() && !resp.dragged() {
        resp.on_hover_text(tr(tip));
    }
}

/// Where the knob is after what the mouse, the wheel and the keys did to it.
fn turned(ui: &Ui, p: &ParamInfo, resp: &egui::Response, v: f32) -> f32 {
    if resp.double_clicked() {
        return p.default;
    }
    let was = travel(p, v);
    let mut at = was;
    if resp.dragged() {
        let d = resp.drag_delta();
        let fine = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
        at += (d.x - d.y) * if fine { 0.0007 } else { 0.006 };
    }
    if resp.has_focus() {
        let arrows = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
        ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, arrows));
        for (key, by) in [(egui::Key::ArrowUp, 0.01), (egui::Key::ArrowRight, 0.01), (egui::Key::ArrowDown, -0.01), (egui::Key::ArrowLeft, -0.01)] {
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key)) {
                at += by;
            }
        }
    }
    if at == was { v } else { p.clamp(from_travel(p, at.clamp(0.0, 1.0))) }
}

/// A knob with its arc lit in `glow`.
pub(super) fn face(p: &egui::Painter, r: Rect, at: f32, glow: Color32) {
    use std::f32::consts::PI;
    let (from, to) = (PI * 0.75, PI * 2.25);
    let c = r.center();
    let k = r.width() * 0.5;
    let arc = |a: f32, b: f32| (0..=28).map(|i| c + egui::Vec2::angled(egui::lerp(a..=b, i as f32 / 28.0)) * (k - 2.0)).collect::<Vec<_>>();
    p.add(egui::Shape::line(arc(from, to), Stroke::new(3.0, white(0.10))));
    let now = egui::lerp(from..=to, at.clamp(0.0, 1.0));
    if at > 0.005 {
        p.add(egui::Shape::line(arc(from, now), Stroke::new(3.0, glow)));
    }
    let body = Rect::from_center_size(c, egui::Vec2::splat((k - 6.0) * 2.0));
    p.circle_filled(c + vec2(0.0, 2.0), k - 6.0, Color32::from_black_alpha(130));
    rounded_vgradient(p, body, k - 6.0, Color32::from_rgb(84, 78, 74), Color32::from_rgb(30, 28, 30));
    p.circle_stroke(c, k - 6.0, Stroke::new(1.0, Color32::from_black_alpha(180)));
    let d = egui::Vec2::angled(now);
    p.line_segment([c + d * (k - 6.0) * 0.35, c + d * (k - 8.0)], Stroke::new(2.4, INK));
}

fn knobs(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, r: Rect) {
    let r = panel(ui, r, "Preamp");
    knob(app, ui, cx, ("drive", "Drive", "How hard the sound is pushed into the tubes"), Rect::from_min_size(r.min, vec2(112.0, r.height())));
    let small = |i: usize| Rect::from_min_size(r.min + vec2(120.0 + 76.0 * i as f32, 18.0), vec2(72.0, r.height() - 30.0));
    knob(app, ui, cx, ("input", "Input Trim", "Brings the track to the level the circuit is made for: -18 dB RMS"), small(0));
    knob(app, ui, cx, ("realism", "Realism", "The feedback, the loading, the crosstalk and the hum of a real unit"), small(1));
    knob(app, ui, cx, ("mix", "Mix", "How much of the preamp and how much of the untouched sound"), small(2));
    knob(app, ui, cx, ("output", "Output", ""), small(3));
}

/// The harmonics of what comes out, beside the strongest tone in it.
fn harmonics(ui: &Ui, cx: &Cx<'_>, r: Rect) {
    let inside = panel(ui, r, "Harmonics");
    let p = ui.painter();
    let heard = cx.live.as_ref().and_then(|l| measured(ui, l));
    let base = inside.bottom() - 13.0;
    let wide = inside.width() / 7.0;
    for (k, n) in (2..=8).enumerate() {
        let x = inside.left() + wide * (k as f32 + 0.5);
        p.text(pos2(x, inside.bottom() - 5.0), Align2::CENTER_CENTER, n, mono(10.0), DIM);
        let slot = Rect::from_min_max(pos2(x - 8.0, inside.top() + 4.0), pos2(x + 8.0, base));
        p.rect_filled(slot, 2.0, white(0.05));
        if let Some(db) = heard.as_ref().map(|h| h[k]) {
            let up = ((db + 90.0) / 80.0).clamp(0.0, 1.0);
            let even = if n % 2 == 0 { GLOW } else { Color32::from_rgb(255, 92, 60) };
            p.rect_filled(slot.with_min_y(base - slot.height() * up), 2.0, even);
            if db > -89.0 {
                p.text(pos2(x, slot.top() + 8.0), Align2::CENTER_CENTER, format!("{db:.0}"), mono(9.0), INK);
            }
        }
    }
    if heard.is_none() {
        p.text(inside.center() - vec2(0.0, 8.0), Align2::CENTER_CENTER, tr("Play a steady note to see them"), regular(11.0), DIM);
    }
}

/// Harmonics 2 to 8 in dB beside the first, a few times a second. `None` when there is no clear tone.
fn measured(ui: &Ui, live: &Live) -> Option<[f32; 7]> {
    let id = egui::Id::unique("valvra_harmonics");
    let now = ui.input(|i| i.time);
    if let Some((at, found)) = ui.data(|d| d.get_temp::<(f64, Option<[f32; 7]>)>(id)).filter(|(at, _)| (0.0..0.09).contains(&(now - at))) {
        let _ = at;
        return found;
    }
    let found = tones(&live.scope());
    ui.data_mut(|d| d.insert_temp(id, (now, found)));
    found
}

fn tones(x: &[f32]) -> Option<[f32; 7]> {
    use std::f32::consts::TAU;
    let n = x.len().min(SCOPE);
    let window = |i: usize| 0.5 - 0.5 * (TAU * i as f32 / n as f32).cos();
    let part = |bin: f32| {
        let turn = TAU * bin / n as f32;
        let (mut re, mut im) = (0.0f32, 0.0f32);
        for (i, v) in x[..n].iter().enumerate() {
            let (s, c) = (turn * i as f32).sin_cos();
            re += v * window(i) * c;
            im += v * window(i) * s;
        }
        re.hypot(im) * 4.0 / n as f32
    };
    // The strongest tone under 2 kHz or so: first roughly, then between two bins.
    let rough = (3..160).map(|b| b as f32).map(|b| (b, part(b))).max_by(|a, b| a.1.total_cmp(&b.1))?;
    let (first, level) = (-4..=4).map(|k| rough.0 + 0.2 * k as f32).map(|b| (b, part(b))).max_by(|a, b| a.1.total_cmp(&b.1))?;
    if level < 1.0e-3 {
        return None;
    }
    Some(std::array::from_fn(|k| {
        let bin = first * (k + 2) as f32;
        if bin > n as f32 * 0.48 { -120.0 } else { 20.0 * (part(bin) / level).max(1.0e-6).log10() }
    }))
}

/// The magnetization of the output transformer against its field, as it goes round.
fn iron(ui: &Ui, cx: &Cx<'_>, r: Rect) {
    let inside = panel(ui, r, "Transformer");
    let p = ui.painter().with_clip_rect(inside);
    p.line_segment([inside.left_center(), inside.right_center()], Stroke::new(1.0, white(0.10)));
    p.line_segment([inside.center_top(), inside.center_bottom()], Stroke::new(1.0, white(0.10)));
    let Some(m) = cx.meters() else { return };
    let id = ui.scope_id().with(("valvra_iron", cx.tid.0));
    let mut seen = ui.data(|d| d.get_temp::<Vec<[f32; 2]>>(id)).unwrap_or_default();
    seen.push([m.field, m.magnetization]);
    if seen.len() > 90 {
        seen.remove(0);
    }
    let most = |k: usize| seen.iter().map(|v| v[k].abs()).fold(1.0e-9f32, f32::max);
    let (h, b) = (most(0), most(1));
    let last = seen.len().saturating_sub(1).max(1) as f32;
    for (i, v) in seen.iter().enumerate() {
        let at = inside.center() + vec2(v[0] / h * inside.width() * 0.45, -v[1] / b * inside.height() * 0.42);
        p.circle_filled(at, 1.8, GLOW.gamma_multiply(0.15 + 0.85 * i as f32 / last));
    }
    ui.data_mut(|d| d.insert_temp(id, seen));
}

/// The stages a mode has of its own.
fn own_stages(mode: usize) -> usize {
    match mode {
        2 | 4 => 3,
        _ => 2,
    }
}

fn chain(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, r: Rect) {
    let inside = panel(ui, r, "Signal Chain");
    let mut top = within(ui, Rect::from_min_max(pos2(r.right() - 210.0, r.top() + 3.0), pos2(r.right() - 8.0, r.top() + 22.0)));
    top.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        combo(app, ui, cx, ("stages", "Stage Count"), 90.0);
        ui.label(egui::RichText::new(tr("Stage Count")).font(regular(10.0)).color(DIM));
    });
    let inside = inside.with_min_y(inside.top() + 6.0);
    let count = match cx.at("stages") {
        0 => own_stages(cx.at("mode")),
        n => n.min(4),
    };
    let end = 128.0;
    let (gap, wide) = (8.0, (inside.width() - 2.0 * end - 8.0 * 5.0) / 4.0);
    let mut x = inside.left();
    let mut place = |wide: f32| {
        let at = Rect::from_min_size(pos2(x, inside.top()), vec2(wide, inside.height()));
        x += wide + gap;
        at
    };
    let node = |ui: &Ui, at: Rect, name: &str| {
        let p = ui.painter();
        p.rect(at, 4.0, Color32::from_rgb(30, 29, 32), Stroke::new(1.0, white(0.08)), StrokeKind::Inside);
        p.text(pos2(at.center().x, at.top() + 10.0), Align2::CENTER_CENTER, name, bold(10.5), INK);
        p.line_segment([at.right_center(), at.right_center() + vec2(gap, 0.0)], Stroke::new(1.0, white(0.22)));
        at.shrink2(vec2(7.0, 0.0))
    };
    let at = place(end);
    let body = node(ui, at, tr("Input"));
    list(app, ui, cx, ("input_iron", "Input Transformer"), Rect::from_min_size(body.min + vec2(0.0, 24.0), vec2(body.width(), 34.0)));
    coil(ui.painter(), body.center_bottom() - vec2(0.0, 36.0));
    for n in 1..=count {
        let at = place(wide);
        let body = node(ui, at, &crate::localized_format!("Stage {n}", n = n));
        let row = |y: f32| Rect::from_min_size(body.min + vec2(0.0, y), vec2(body.width(), 32.0));
        list(app, ui, cx, (&format!("tube{n}"), "Tube"), row(18.0));
        list(app, ui, cx, (&format!("topology{n}"), "Topology"), row(50.0));
        let half = |i: f32| Rect::from_min_size(body.min + vec2(i * body.width() * 0.5, 84.0), vec2(body.width() * 0.5, body.height() - 86.0));
        knob(app, ui, cx, (&format!("drive{n}"), "Drive", ""), half(0.0));
        knob(app, ui, cx, (&format!("bias{n}"), "Bias", ""), half(1.0));
    }
    let at = place(end);
    let body = node(ui, at, tr("Output"));
    list(app, ui, cx, ("output_iron", "Output Transformer"), Rect::from_min_size(body.min + vec2(0.0, 24.0), vec2(body.width(), 34.0)));
    coil(ui.painter(), body.center_bottom() - vec2(0.0, 36.0));
    if cx.at("mode") == 2 && count < 4 {
        let at = place(wide);
        let body = node(ui, at, "Culture Vulture");
        list(app, ui, cx, ("cv_mode", "Mode"), Rect::from_min_size(body.min + vec2(0.0, 18.0), vec2(body.width(), 32.0)));
        knob(app, ui, cx, ("cv_bias", "Bias (g3)", ""), Rect::from_min_size(body.min + vec2(0.0, 58.0), vec2(body.width(), body.height() - 60.0)));
    }
}

/// The two windings of a transformer.
fn coil(p: &egui::Painter, c: egui::Pos2) {
    for side in [-1.0, 1.0] {
        for k in -2..=2 {
            p.circle_stroke(c + vec2(side * 9.0, k as f32 * 8.0), 4.5, Stroke::new(1.3, GLOW.gamma_multiply(0.7)));
        }
        p.line_segment([c + vec2(side * 1.5, -22.0), c + vec2(side * 1.5, 22.0)], Stroke::new(1.3, white(0.4)));
    }
}

fn engine(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, r: Rect) {
    let r = panel(ui, r, "Analog Engine");
    let row = |y: f32| Rect::from_min_size(r.min + vec2(0.0, y), vec2(124.0, 34.0));
    list(app, ui, cx, ("engine", "After the tubes"), row(0.0));
    list(app, ui, cx, ("routing", "Stereo Routing"), row(38.0));
    list(app, ui, cx, ("limiter", "Output Safety"), row(76.0));
    let half = |x: f32, y: f32| Rect::from_min_size(r.min + vec2(130.0 + x * 66.0, y), vec2(64.0, 66.0));
    knob(app, ui, cx, ("engine_amount", "Amount", ""), half(0.0, 0.0));
    knob(app, ui, cx, ("engine_mix", "Mix", ""), half(1.0, 0.0));
    if cx.at("limiter") > 0 {
        knob(app, ui, cx, ("ceiling", "Ceiling", ""), half(0.0, 70.0));
    }
    if cx.at("limiter") == 2 {
        knob(app, ui, cx, ("lookahead", "Lookahead", ""), half(1.0, 70.0));
    }
}

fn level(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, r: Rect) {
    let r = panel(ui, r, "Level");
    let half = r.width() * 0.5 - 4.0;
    list(app, ui, cx, ("match", "Level Match"), Rect::from_min_size(r.min, vec2(half, 34.0)));
    list(app, ui, cx, ("profile", "Target Profile"), Rect::from_min_size(r.min + vec2(half + 8.0, 0.0), vec2(half, 34.0)));
    let m = cx.meters();
    let heard = m.filter(|m| m.input_db > -80.0);
    let mut keys = within(ui, Rect::from_min_size(r.min + vec2(0.0, 40.0), vec2(r.width(), 22.0)));
    keys.horizontal(|ui| {
        let calibrate = ui.add_enabled(heard.is_some(), egui::Button::new(tr("Set Input to -18 dB")).small());
        if let (true, Some(m)) = (calibrate.on_hover_text(tr("Turns the input trim so that what plays now is at -18 dB RMS")).clicked(), heard) {
            set(app, cx, "input", (cx.v("input") - 18.0 - m.input_db).clamp(-24.0, 24.0));
            app.engine.end_merge();
        }
        let same = ui.add_enabled(heard.is_some(), egui::Button::new(tr("Analyze Match")).small());
        if let (true, Some(m)) = (same.on_hover_text(tr("Has what comes out as loud as what goes in, from what plays now")).clicked(), heard) {
            let p = json!({"track": cx.tid.0, "slot": cx.slot, "params": {"analyzed": (m.input_db - m.output_db).clamp(-24.0, 24.0), "match": 2}});
            let _ = app.run("mix.insert_params", p);
        }
    });
    let bars = Rect::from_min_max(r.min + vec2(0.0, 70.0), pos2(r.right(), r.top() + 106.0));
    for (k, (name, db)) in [("Input", m.map(|m| m.input_db)), ("Output", m.map(|m| m.output_peak_db))].into_iter().enumerate() {
        let y = bars.top() + 18.0 * k as f32;
        let p = ui.painter();
        p.text(pos2(bars.left(), y + 6.0), Align2::LEFT_CENTER, tr(name), regular(10.0), DIM);
        let bar = Rect::from_min_max(pos2(bars.left() + 48.0, y + 1.0), pos2(bars.right() - 56.0, y + 11.0));
        p.rect_filled(bar, 2.0, white(0.06));
        let db = db.unwrap_or(-120.0);
        let at = |db: f32| egui::lerp(bar.x_range(), ((db + 60.0) / 60.0).clamp(0.0, 1.0));
        if k == 0 {
            p.rect_filled(Rect::from_x_y_ranges(at(-21.0)..=at(-15.0), bar.y_range()), 0.0, GOOD.gamma_multiply(0.25));
        }
        p.rect_filled(bar.with_max_x(at(db)), 2.0, GLOW);
        let text = if db < -90.0 { "-∞ dB".to_owned() } else { format!("{db:.1} dB") };
        p.text(pos2(bars.right(), y + 6.0), Align2::RIGHT_CENTER, text, mono(10.0), INK);
    }
    let advice = match heard {
        None => tr("Play the track to see its level").to_owned(),
        Some(m) => {
            let why = [
                "In the range this circuit is made for",
                "Underdriven: the input is low",
                "Overdriven: the input is hot",
                "Underdriven: turn the drive up",
                "Overdriven: turn the drive down",
                "The output is over",
                "The power supply gives in",
            ];
            format!("{:.0} %  ·  {}", m.score, tr(why.get(m.reason as usize).copied().unwrap_or(why[0])))
        }
    };
    let ink = if heard.is_some_and(|m| m.reason == 0) { GOOD } else { GLOW };
    ui.painter().text(pos2(r.left(), r.bottom() - 8.0), Align2::LEFT_CENTER, advice, regular(11.0), if heard.is_some() { ink } else { DIM });
}

fn unit(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, r: Rect) {
    let r = panel(ui, r, "Unit");
    let half = r.width() * 0.5 - 4.0;
    list(app, ui, cx, ("spread", "Component Spread"), Rect::from_min_size(r.min, vec2(half, 34.0)));
    list(app, ui, cx, ("mains", "Mains Frequency"), Rect::from_min_size(r.min + vec2(half + 8.0, 0.0), vec2(half, 34.0)));
    let mut keys = within(ui, Rect::from_min_size(r.min + vec2(0.0, 40.0), vec2(r.width(), 48.0)));
    keys.horizontal_wrapped(|ui| {
        let other = ui.add(egui::Button::new(tr("Another Unit")).small());
        if other.on_hover_text(tr("The same circuit with other tubes and parts: each one sounds a little different")).clicked() {
            let next = (cx.v("seed").max(0.0) as u32).wrapping_mul(1_664_525).wrapping_add(1_013_904_223) % soundcraft_dsp::plugins::valvra::SEEDS;
            set(app, cx, "seed", next as f32);
            app.engine.end_merge();
        }
        let warm = ui.add_enabled(cx.live.is_some(), egui::Button::new(tr("Warm Up")).small());
        if let (true, Some(l)) = (warm.on_hover_text(tr("Starts it cold: the tubes take half a minute to come up")).clicked(), &cx.live) {
            l.warm_up();
        }
        let mut only = cx.v("delta") >= 0.5;
        if crate::widgets::checkbox(ui, &mut only, tr("Hear What It Adds")).changed() {
            set(app, cx, "delta", f32::from(u8::from(only)));
            app.engine.end_merge();
        }
    });
    if let Some(m) = cx.meters() {
        let p = ui.painter();
        let lines = [
            (tr("Supply sag"), format!("{:.1} %", m.sag_percent)),
            (tr("Warmth"), format!("{:.0} %", m.warmup * 100.0)),
            (tr("Gain reduction"), format!("{:.1} dB", m.reduction_db)),
        ];
        for (k, (name, v)) in lines.into_iter().enumerate() {
            let y = r.bottom() - 8.0 - 15.0 * (2 - k) as f32;
            p.text(pos2(r.left(), y), Align2::LEFT_CENTER, name, regular(10.5), DIM);
            p.text(pos2(r.right(), y), Align2::RIGHT_CENTER, v, mono(10.5), INK);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harmonics_are_read_beside_the_strongest_tone() {
        let turn = std::f32::consts::TAU * 20.4 / SCOPE as f32;
        let x: Vec<f32> = (0..SCOPE).map(|i| 0.5 * (turn * i as f32).sin() + 0.05 * (3.0 * turn * i as f32).sin()).collect();
        let h = tones(&x).unwrap();
        assert!((h[1] + 20.0).abs() < 1.0 && h[0] < -40.0, "{h:?}");
        assert!(tones(&vec![0.0; SCOPE]).is_none());
    }

    #[test]
    fn a_typed_value_is_in_the_units_that_are_shown() {
        let p = INFO.param("mix").unwrap();
        assert_eq!((shown(p, 0.5), scale("mix")), ("50 %".to_owned(), 100.0));
        let d = INFO.param("drive").unwrap();
        assert!((from_travel(d, travel(d, 1.7)) - 1.7).abs() < 1e-5);
    }
}
