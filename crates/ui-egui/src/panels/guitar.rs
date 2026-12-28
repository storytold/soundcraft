//! The guitar rig's window: the chain of pedals, amplifiers and cabinets from the guitar to the speaker, the knobs of the one
//! that is chosen, the levels at both ends and a tuner. The same dark chassis in every theme, as the preamp's.
//!
//! Every change goes through the `mix.guitar_*` commands, so it undoes and scripts like any edit.

mod chain;
mod knobs;
mod tuner;

use super::valvra::{dress, face, within};
use crate::SoundApp;
use crate::localization::{guitar_text as word, text as tr};
use crate::theme::{bold, mono, regular};
use crate::widgets::{icon_button, rounded_vgradient, show_focus};
use egui::{Align2, Color32, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::{Value, json};
use soundcraft_dsp::plugins::guitar::catalog::Effect;
use soundcraft_dsp::plugins::guitar::rig::{Node, Rig};
use soundcraft_dsp::plugins::guitar::rigs::RIGS;
use soundcraft_dsp::plugins::guitar::{INFO, Live, live};
use soundcraft_engine::cmd::guitar::EXTENSION;
use soundcraft_model::{Insert, TrackId};

pub(super) const SIZE: egui::Vec2 = vec2(980.0, 640.0);
const INK: Color32 = Color32::from_rgb(236, 230, 220);
const DIM: Color32 = Color32::from_rgb(160, 152, 140);
const PANEL: Color32 = Color32::from_rgb(20, 20, 23);
const GLOW: Color32 = Color32::from_rgb(255, 140, 26);
const GOOD: Color32 = Color32::from_rgb(105, 210, 130);
const BAD: Color32 = Color32::from_rgb(240, 90, 80);

fn white(alpha: f32) -> Color32 {
    Color32::from_white_alpha((alpha * 255.0) as u8)
}

/// The kinds of effects in the order a guitar goes through them, and the colour of each.
const KINDS: [(&str, Color32); 11] = [
    ("dynamics", Color32::from_rgb(92, 190, 160)),
    ("drive", Color32::from_rgb(240, 120, 60)),
    ("amp", Color32::from_rgb(232, 176, 72)),
    ("cab", Color32::from_rgb(190, 150, 110)),
    ("eq", Color32::from_rgb(120, 180, 240)),
    ("modulation", Color32::from_rgb(180, 130, 240)),
    ("delay", Color32::from_rgb(90, 160, 235)),
    ("reverb", Color32::from_rgb(80, 200, 220)),
    ("pitch", Color32::from_rgb(235, 110, 170)),
    ("synth", Color32::from_rgb(170, 210, 90)),
    ("utility", Color32::from_rgb(170, 170, 175)),
];

fn colour(e: Option<&Effect>) -> Color32 {
    e.and_then(|e| KINDS.iter().find(|k| k.0 == e.category)).map_or(Color32::GRAY, |k| k.1)
}

/// What the window keeps while it is open.
#[derive(Clone, Copy, Default)]
struct View {
    chosen: u32,
    /// The knobs a player doesn't need at first are on show too.
    all: bool,
    tuner: bool,
}

struct Cx {
    tid: TrackId,
    slot: usize,
    rig: Rig,
    on: bool,
    preset: String,
    levels: [f32; 2],
    live: Option<std::sync::Arc<Live>>,
}

impl Cx {
    fn place(&self, id: u32) -> Option<usize> {
        self.rig.nodes.iter().position(|n| n.id == id)
    }
}

/// Runs a command on the rig, and says what went wrong. Changes with the same `gesture` are one step to undo.
fn run(app: &mut SoundApp, cx: &Cx, cmd: &str, mut p: Value, gesture: Option<&str>) -> Option<Value> {
    p["track"] = json!(cx.tid.0);
    p["slot"] = json!(cx.slot);
    let done = match gesture {
        Some(g) => app.engine.execute_merged(cmd, &p, &format!("guitar:{}:{}:{g}", cx.tid.0, cx.slot)).map_err(|e| e.to_string()),
        None => app.run(cmd, p).map_err(|e| e.clone()),
    };
    done.map_err(|e| app.ui.say(crate::localization::error_text(&e))).ok()
}

pub(super) fn show(app: &mut SoundApp, ui: &mut Ui, tid: TrackId, slot: usize, ins: &Insert) {
    let level = |id: &str| ins.params.get(id).copied().unwrap_or(0.0);
    let cx = Cx {
        tid,
        slot,
        rig: Rig::of_state(ins.state_bytes().as_deref()),
        on: ins.active && !ins.bypass,
        preset: ins.preset.clone(),
        levels: [level("input"), level("output")],
        live: live(tid.0, slot),
    };
    let id = egui::Id::unique("guitar_window").with((tid.0, slot));
    let mut view = ui.data(|d| d.get_temp::<View>(id)).unwrap_or_default();
    if cx.place(view.chosen).is_none() {
        // The amplifier is what most people turn first.
        let amp = cx.rig.nodes.iter().find(|n| n.effect().is_some_and(|e| e.category == "amp")).or_else(|| cx.rig.nodes.first());
        view.chosen = amp.map_or(0, |n| n.id);
    }
    egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| {
        dress(ui);
        let (r, _) = ui.allocate_exact_size(SIZE, Sense::hover());
        rounded_vgradient(ui.painter(), r, 8.0, Color32::from_rgb(40, 38, 40), Color32::from_rgb(24, 23, 26));
        let r = r.shrink(12.0);
        header(app, ui, &cx, &mut view, r.with_max_y(r.top() + 40.0));
        let row = Rect::from_min_size(r.min + vec2(0.0, 50.0), vec2(r.width(), 176.0));
        let end = |k: usize| Rect::from_min_size(pos2(if k == 0 { row.left() } else { row.right() - 78.0 }, row.top()), vec2(78.0, row.height()));
        (0..2).for_each(|k| level_knob(app, ui, &cx, k, end(k)));
        chain::show(app, ui, &cx, &mut view, Rect::from_min_max(pos2(row.left() + 86.0, row.top()), pos2(row.right() - 86.0, row.bottom())));
        let low = Rect::from_min_max(r.min + vec2(0.0, 236.0), r.max);
        if view.tuner {
            tuner::show(ui, &cx, low);
        } else {
            knobs::show(app, ui, &cx, &mut view, low);
        }
    });
    ui.data_mut(|d| d.insert_temp(id, view));
    if cx.live.is_some() {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(40));
    }
}

fn header(app: &mut SoundApp, ui: &mut Ui, cx: &Cx, view: &mut View, r: Rect) {
    let track = app.engine.session().track(cx.tid).map(|t| t.name.clone()).unwrap_or_default();
    let mut key = within(ui, Rect::from_min_size(r.min + vec2(2.0, 5.0), vec2(30.0, 30.0)));
    let name = crate::localized_format!("Guitar rig of {track}", track = track);
    if icon_button(&mut key, vec2(30.0, 30.0), "power", cx.on, &name).on_hover_text(tr("Turns the whole rig on or off")).clicked() {
        let _ = app.run("mix.insert_bypass", json!({"track": cx.tid.0, "slot": cx.slot}));
    }
    let p = ui.painter();
    p.text(r.min + vec2(44.0, 14.0), Align2::LEFT_CENTER, "ORION GUITAR", bold(19.0), if cx.on { GLOW } else { DIM });
    let state = if cx.on { track } else { format!("{track}  ·  {}", tr("off: the sound goes past it")) };
    p.text(r.min + vec2(44.0, 32.0), Align2::LEFT_CENTER, state, regular(11.0), DIM);
    let mut ui = within(ui, Rect::from_min_max(pos2(r.right() - 430.0, r.top() + 7.0), pos2(r.right(), r.top() + 33.0)));
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if ui.selectable_label(view.tuner, tr("Tuner")).on_hover_text(tr("The note of the string you play")).clicked() {
            view.tuner = !view.tuner;
        }
        let shown = if cx.preset.starts_with('<') || cx.preset.is_empty() { tr("Rigs") } else { tr(&cx.preset) };
        ui.menu_button(shown, |ui| rigs(app, ui, cx));
    });
}

fn rigs(app: &mut SoundApp, ui: &mut Ui, cx: &Cx) {
    let mut group = "";
    for ready in &RIGS {
        if ready.group != group {
            group = ready.group;
            ui.label(egui::RichText::new(tr(group)).color(DIM));
        }
        if ui.selectable_label(cx.preset == ready.name, tr(ready.name)).clicked() {
            run(app, cx, "mix.guitar_rig", json!({"name": ready.name}), None);
            ui.close();
        }
    }
    ui.separator();
    if ui.button(tr("Empty Rig")).clicked() {
        run(app, cx, "mix.guitar_rig", json!({}), None);
        ui.close();
    }
    if ui.button(tr("Open a Rig...")).clicked() {
        if let Some(path) = choose(app, "mix.guitar_rig", &[EXTENSION]) {
            run(app, cx, "mix.guitar_rig", json!({"path": path}), None);
        }
        ui.close();
    }
    if ui.button(tr("Save the Rig...")).clicked() {
        save(app, cx);
        ui.close();
    }
}

fn choose(app: &SoundApp, id: &str, endings: &[&str]) -> Option<String> {
    app.services.pick_open.as_ref().and_then(|pick| pick(id, endings)).map(|p| p.to_string_lossy().into_owned())
}

fn save(app: &mut SoundApp, cx: &Cx) {
    let name = if cx.preset.starts_with('<') || cx.preset.is_empty() { tr("My Rig") } else { tr(&cx.preset) };
    let name: String = name.chars().map(|c| if c.is_alphanumeric() || " -_".contains(c) { c } else { '_' }).collect();
    let start = std::path::PathBuf::from(format!("{name}.{EXTENSION}"));
    let Some(path) = app.services.pick_save.as_ref().and_then(|pick| pick(tr("Save the Rig..."), &start)) else { return };
    // The chooser has asked before a file is replaced.
    if let Some(done) = run(app, cx, "mix.guitar_save", json!({"path": path, "replace": true}), None) {
        app.ui.say(crate::localized_format!("Written to {path}", path = done["path"].as_str().unwrap_or_default()));
    }
}

/// The level at one end of the chain, with its meter.
fn level_knob(app: &mut SoundApp, ui: &mut Ui, cx: &Cx, k: usize, r: Rect) {
    let Some(p) = INFO.params.get(k) else { return };
    ui.painter().rect(r, 5.0, PANEL, Stroke::new(1.0, white(0.07)), StrokeKind::Inside);
    let name = tr(p.name);
    ui.painter().text(pos2(r.center().x, r.top() + 13.0), Align2::CENTER_CENTER, name, bold(11.0), GLOW);
    let round = Rect::from_center_size(pos2(r.center().x, r.top() + 52.0), egui::Vec2::splat(54.0));
    let resp = ui.interact(round, ui.scope_id().with(("guitar_level", k)), Sense::click_and_drag());
    let v = cx.levels[k];
    resp.widget_info(|| egui::WidgetInfo::slider(true, f64::from(v), name));
    crate::widgets::say_value(&resp, || p.format(v));
    let at = p.to_normalized(v);
    let mut to = knobs::turned(ui, &resp, at);
    if resp.double_clicked() {
        to = p.to_normalized(p.default);
    }
    if to != at {
        let change = json!({"track": cx.tid.0, "slot": cx.slot, "param": p.id, "value": p.from_normalized(to)});
        if let Err(e) = app.engine.execute_merged("mix.insert_param", &change, &format!("guitar:{}:{}:{}", cx.tid.0, cx.slot, p.id)) {
            app.ui.say(crate::localization::error_text(&e.to_string()));
        }
    }
    knobs::rest(app, &resp);
    face(ui.painter(), round, to, GLOW);
    show_focus(ui.painter(), round, &resp);
    ui.painter().text(pos2(r.center().x, r.top() + 90.0), Align2::CENTER_CENTER, p.format(p.from_normalized(to)), mono(10.5), INK);
    let peak = cx.live.as_ref().map_or(0.0, |l| l.peaks()[k]);
    meter(ui, Rect::from_min_max(pos2(r.left() + 10.0, r.top() + 106.0), pos2(r.right() - 10.0, r.bottom() - 10.0)), peak);
}

fn meter(ui: &Ui, r: Rect, peak: f32) {
    let db = if peak > 1.0e-5 { 20.0 * peak.log10() } else { -100.0 };
    let lights = 12;
    let step = r.height() / lights as f32;
    for i in 0..lights {
        let over = -3.0 * i as f32 - 1.0;
        let c = if i == 0 {
            BAD
        } else if i < 4 {
            GLOW
        } else {
            GOOD
        };
        let at = Rect::from_min_size(r.min + vec2(0.0, step * i as f32), vec2(r.width(), step - 1.5));
        ui.painter().rect_filled(at, 1.0, if db >= over { c } else { white(0.06) });
    }
}
