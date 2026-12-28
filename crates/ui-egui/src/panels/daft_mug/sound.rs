//! The settings of the chosen pad, group by group, and the knob they are turned with.

use super::style::{self, CYAN, DIM, INK, heading};
use super::{Cx, View, choose, pad_command, set};
use crate::SoundApp;
use crate::localization::text as tr;
use crate::panels::plugins::{ParamAt, edit_param};
use egui::{Align2, Color32, Rect, Sense, Stroke, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_dsp::ParamInfo;
use soundcraft_dsp::plugins::daft_mug::{BANDS, EqBand, INFO, REVERBS, band_of, pad_param, response_db};

/// The least room a knob takes: a longer label has more.
const CELL: egui::Vec2 = vec2(66.0, 78.0);

/// What a parameter is, without the pad it is of.
fn what(p: &ParamInfo) -> &str {
    p.id.get(6..).filter(|_| p.id.starts_with("pad")).unwrap_or(p.id)
}

/// A value as the window shows it.
fn shown(p: &ParamInfo, v: f32) -> String {
    let percent = |v: f32| format!("{:.0} %", v * 100.0);
    match what(p) {
        "gain" | "global_master" if v <= -60.0 => "-∞ dB".to_string(),
        "pan" => crate::widgets::pan_text(v),
        "velsens" | "sustain" | "start" | "end" | "loopstart" => percent(v),
        "velcurve" if v.abs() < 0.005 => tr("Linear").to_string(),
        "velcurve" => format!("{} {}", tr(if v > 0.0 { "Hard" } else { "Soft" }), percent(v.abs())),
        "fx_crush_bits" => format!("{v:.1} bits"),
        "fx_crush_rate" => format!("÷ {v:.1}"),
        w if w.ends_with("_q") => format!("{v:.2}"),
        _ => p.format(v),
    }
}

/// A typed value. Shares are typed as a percentage.
fn typed(p: &ParamInfo, text: &str) -> Option<f32> {
    let number = || text.trim().trim_end_matches(['%', ' ']).replace(',', ".").parse::<f32>().ok();
    match what(p) {
        "velsens" | "sustain" | "start" | "end" | "loopstart" | "velcurve" | "pan" => number().map(|n| p.clamp(n / 100.0)),
        w if w.ends_with("_q") || w.starts_with("fx_crush") => number().map(|n| p.clamp(n)),
        _ => p.parse(&text.replace(',', ".")),
    }
}

/// A knob for one of the pad's parameters.
pub(super) fn knob(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, id: &str, label: &str) {
    if let Some(p) = pad_param(cx.pad, id) {
        turn(app, ui, cx, p, label);
    }
}

/// A knob for a parameter of all pads.
pub(super) fn shared_knob(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, id: &str, label: &str) {
    let Some(p) = INFO.param(id) else { return };
    let v = cx.shared(id);
    let (r, resp) = ui.allocate_exact_size(vec2(108.0, 40.0), Sense::click_and_drag());
    let round = Rect::from_min_size(r.min, vec2(40.0, 40.0));
    let x = control(ui, cx, p, tr(label), &resp, v);
    dial(ui, p, round, &resp, x, CYAN);
    let paint = ui.painter();
    paint.text(pos2(round.right() + 4.0, r.center().y - 8.0), Align2::LEFT_CENTER, tr(label), style::font(10.5), DIM);
    paint.text(pos2(round.right() + 4.0, r.center().y + 7.0), Align2::LEFT_CENTER, shown(p, x), style::font(11.0), INK);
    apply(app, ui, cx, p, tr(label), &resp, [v, x]);
}

fn turn(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, p: &'static ParamInfo, label: &str) {
    let v = cx.ins.params.get(p.id).copied().unwrap_or(p.default);
    let wide = ui.painter().layout_no_wrap(tr(label).to_string(), style::font(10.5), DIM).size().x + 8.0;
    let (r, resp) = ui.allocate_exact_size(vec2(CELL.x.max(wide), CELL.y), Sense::click_and_drag());
    let x = control(ui, cx, p, tr(label), &resp, v);
    let round = Rect::from_center_size(pos2(r.center().x, r.top() + 36.0), vec2(42.0, 42.0));
    dial(ui, p, round, &resp, x, cx.tint(cx.pad));
    let paint = ui.painter();
    paint.text(pos2(r.center().x, r.top() + 6.0), Align2::CENTER_CENTER, tr(label), style::font(10.5), DIM);
    paint.text(pos2(r.center().x, r.bottom() - 8.0), Align2::CENTER_CENTER, shown(p, x), style::font(11.0), INK);
    apply(app, ui, cx, p, tr(label), &resp, [v, x]);
}

/// Where the hand puts the knob: a drag or the arrow keys turn it (Ctrl finely), a double-click sets the default, and a
/// right-click asks for a number.
fn control(ui: &mut Ui, cx: &Cx<'_>, p: &'static ParamInfo, name: &str, resp: &egui::Response, v: f32) -> f32 {
    resp.widget_info(|| egui::WidgetInfo::slider(true, f64::from(v), name));
    crate::widgets::say_value(resp, || shown(p, v));
    let mut at = p.to_normalized(v);
    // The place between two whole values while a drag goes on.
    let travel = resp.id.with("travel");
    if resp.dragged() {
        let d = resp.drag_delta();
        let fine = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
        at = ui.data(|m| m.get_temp::<f32>(travel)).unwrap_or(at);
        at = (at + (d.x - d.y) * if fine { 0.0005 } else { 0.006 }).clamp(0.0, 1.0);
        ui.data_mut(|m| m.insert_temp(travel, at));
    } else if resp.drag_stopped() {
        ui.data_mut(|m| m.remove::<f32>(travel));
    }
    if resp.has_focus() {
        let arrows = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
        ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, arrows));
        for (key, by) in [(egui::Key::ArrowUp, 0.01), (egui::Key::ArrowRight, 0.01), (egui::Key::ArrowDown, -0.01), (egui::Key::ArrowLeft, -0.01)] {
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key)) {
                at = (at + by).clamp(0.0, 1.0);
            }
        }
    }
    let mut x = if (at - p.to_normalized(v)).abs() < 1.0e-6 { v } else { p.clamp(p.from_normalized(at)) };
    if resp.double_clicked() {
        x = p.default;
    }
    let field = resp.id.with(("typed", cx.pad));
    resp.context_menu(|ui| {
        let mut text = ui.data(|d| d.get_temp::<String>(field)).unwrap_or_else(|| shown(p, v));
        let edit = crate::widgets::named_text_field(ui.add(egui::TextEdit::singleline(&mut text).desired_width(90.0)), name);
        if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            if let Some(n) = typed(p, &text) {
                x = n;
            }
            ui.data_mut(|d| d.remove::<String>(field));
            ui.close();
        } else {
            ui.data_mut(|d| d.insert_temp(field, text));
        }
    });
    if !resp.context_menu_opened() {
        ui.data_mut(|d| d.remove::<String>(field));
    }
    x
}

fn dial(ui: &Ui, p: &ParamInfo, r: Rect, resp: &egui::Response, x: f32, tint: Color32) {
    let from = if p.min < 0.0 && p.max > 0.0 && what(p) != "gain" && what(p) != "global_master" { p.to_normalized(0.0) } else { 0.0 };
    crate::widgets::lit_knob(ui.painter(), r, p.to_normalized(x), from, tint);
    crate::widgets::show_focus(ui.painter(), r, resp);
}

fn apply(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, p: &'static ParamInfo, name: &str, resp: &egui::Response, [v, x]: [f32; 2]) {
    if x != v {
        let at = ParamAt { tid: cx.tid, slot: soundcraft_mix::INSTRUMENT_SLOT, instrument: true, plugin: &cx.ins.plugin };
        edit_param(app, ui, &at, p, name, [v, x], None);
    }
    if resp.drag_stopped() || resp.double_clicked() || resp.lost_focus() {
        app.engine.end_merge();
    }
}

/// A list for a parameter that is one of several.
fn list(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, id: &str, label: &str, width: f32) {
    let Some(p) = pad_param(cx.pad, id) else { return };
    let now = cx.v(id).round().max(0.0) as usize;
    let menu = egui::ComboBox::from_id_salt(p.id).width(width).selected_text(tr(p.choices.get(now).copied().unwrap_or(""))).show_ui(ui, |ui| {
        for (i, name) in p.choices.iter().enumerate() {
            if ui.selectable_label(i == now, tr(name)).clicked() {
                set(app, cx, id, i as f32);
            }
        }
    });
    menu.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, tr(label)));
}

fn switch(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, id: &str, label: &str) {
    let on = cx.v(id) >= 0.5;
    if style::lit_button(ui, tr(label), on).clicked() {
        set(app, cx, id, f32::from(u8::from(!on)));
    }
}

fn row(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        add(ui);
    });
}

pub(super) fn sound(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>) {
    row(ui, |ui| {
        knob(app, ui, cx, "gain", "Volume");
        knob(app, ui, cx, "pitch", "Pitch");
        knob(app, ui, cx, "pan", "Pan");
        knob(app, ui, cx, "velsens", "Velocity");
        knob(app, ui, cx, "velcurve", "Vel. Curve");
    });
    ui.add_space(4.0);
    row(ui, |ui| {
        ui.label(tr("Mode"));
        list(app, ui, cx, "mode", "Mode", 116.0);
        switch(app, ui, cx, "reverse", "Reverse");
        switch(app, ui, cx, "chromatic", "Chromatic");
    });
    ui.add_space(4.0);
    row(ui, |ui| note(app, ui, cx));
    if cx.v("mode").round() == 3.0 {
        row(ui, |ui| {
            knob(app, ui, cx, "loopstart", "Loop Start");
            knob(app, ui, cx, "loopfade", "Crossfade");
        });
    }
    ui.separator();
    tempo(app, ui, cx);
}

/// The note that plays the pad, and the group of pads that cut each other.
fn note(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>) {
    let label = ui.label(tr("MIDI Note"));
    let mut n = cx.v("note").round() as i32;
    let field =
        egui::DragValue::new(&mut n).range(0..=127).speed(0.15).custom_formatter(|v, _| soundcraft_midi::note_name(v.clamp(0.0, 127.0) as u8));
    if ui.add(field).labelled_by(label.id).changed()
        && let Some(p) = pad_param(cx.pad, "note")
    {
        let _ = app.engine.execute_merged(
            "mix.instrument_param",
            &json!({"track": cx.tid.0, "param": p.id, "value": n}),
            &format!("instrument_param:{}:{}", cx.tid.0, p.id),
        );
    }
    let mut learning = cx.live.as_ref().is_some_and(|l| l.learning() == Some(cx.pad));
    let can = cx.live.is_some();
    let learn = ui
        .add_enabled_ui(can, |ui| style::lit_button(ui, tr("MIDI Learn"), learning))
        .inner
        .on_hover_text(tr("Then play the note for this pad on the keyboard"));
    if learn.clicked()
        && let Some(live) = &cx.live
    {
        learning = !learning;
        live.learn(learning.then_some(cx.pad));
    }
    let now = cx.v("choke").round() as usize;
    let name = |n: usize| if n == 0 { tr("None").to_string() } else { n.to_string() };
    ui.label(tr("Choke"));
    let menu = egui::ComboBox::from_id_salt("daft_choke").width(64.0).selected_text(name(now)).show_ui(ui, |ui| {
        for n in 0..=8 {
            if ui.selectable_label(n == now, name(n)).clicked() {
                set(app, cx, "choke", n as f32);
            }
        }
    });
    menu.response.on_hover_text(tr("Pads of the same group cut each other, like an open and a closed hi-hat"));
}

/// The sample's tempo, and the one it plays at.
fn tempo(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>) {
    let Some(held) = cx.pads.get(cx.pad).filter(|p| p.source.is_some()) else {
        ui.label(egui::RichText::new(tr("Load a sample to set its tempo.")).color(DIM));
        return;
    };
    let id = ui.scope_id().with(("daft_tempo", cx.pad));
    let (mut own, mut target) = ui.data(|d| d.get_temp::<(f64, f64)>(id)).unwrap_or((held.bpm, held.target_bpm));
    let mut give = None;
    row(ui, |ui| {
        let label = ui.label(tr("Sample tempo"));
        let a = ui.add(egui::DragValue::new(&mut own).range(0.0..=400.0).speed(0.2).max_decimals(1).suffix(" BPM")).labelled_by(label.id);
        if ui.button(tr("Detect")).clicked() {
            give = Some(json!({"detect": true}));
        }
        let label = ui.label(tr("Plays at"));
        let b = ui.add(egui::DragValue::new(&mut target).range(0.0..=400.0).speed(0.2).max_decimals(1).suffix(" BPM")).labelled_by(label.id);
        // Another tempo takes a moment to work out: once the hand lets go.
        let busy = [&a, &b].iter().any(|r| r.dragged() || r.has_focus());
        if busy {
            ui.data_mut(|d| d.insert_temp(id, (own, target)));
        } else {
            ui.data_mut(|d| d.remove::<(f64, f64)>(id));
            if (own, target) != (held.bpm, held.target_bpm) {
                give = Some(json!({"bpm": own, "target": target}));
            }
        }
    });
    row(ui, |ui| {
        let song = app.engine.session().tempo.tempo_at_tick(0);
        let button = egui::Button::new(crate::localized_format!("At the session's tempo ({bpm:.1})", bpm = song));
        if ui.add_enabled(held.bpm > 0.0, button).on_disabled_hover_text(tr("The sample's own tempo comes first")).clicked() {
            give = Some(json!({"target": song}));
        }
        if ui.add_enabled(held.target_bpm > 0.0, egui::Button::new(tr("At its own"))).clicked() {
            give = Some(json!({"target": 0}));
        }
    });
    ui.label(egui::RichText::new(tr("The pitch does not change. From half to double the sample's tempo.")).small().color(DIM));
    if let Some(p) = give {
        pad_command(app, cx, "mix.pad_tempo", cx.pad, p);
    }
}

pub(super) fn envelope(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 86.0), Sense::hover());
    draw_envelope(ui, cx, r);
    ui.add_space(6.0);
    row(ui, |ui| {
        knob(app, ui, cx, "attack", "Attack");
        knob(app, ui, cx, "decay", "Decay");
        knob(app, ui, cx, "sustain", "Sustain");
        knob(app, ui, cx, "release", "Release");
    });
    ui.separator();
    heading(ui, tr("Fades of the sample"));
    row(ui, |ui| {
        knob(app, ui, cx, "fadein", "Fade In");
        knob(app, ui, cx, "fadeout", "Fade Out");
    });
    ui.label(egui::RichText::new(tr("The release is heard in the Gate and Loop modes, when the key is let go.")).small().color(DIM));
}

fn draw_envelope(ui: &Ui, cx: &Cx<'_>, r: Rect) {
    let p = ui.painter();
    p.rect_filled(r, 6.0, Color32::from_black_alpha(150));
    // Each part has room for its time, more slowly the longer it is.
    let wide = |ms: f32| (ms / 5000.0).powf(0.4) * r.width() * 0.27;
    let inside = r.shrink2(vec2(6.0, 8.0));
    let y = |v: f32| egui::lerp(inside.bottom()..=inside.top(), v);
    let (a, d, s) = (wide(cx.v("attack")), wide(cx.v("decay")), cx.v("sustain"));
    let hold = inside.right() - wide(cx.v("release"));
    let left = inside.left();
    let line =
        [pos2(left, y(0.0)), pos2(left + a, y(1.0)), pos2(left + a + d, y(s)), pos2(hold.max(left + a + d), y(s)), pos2(inside.right(), y(0.0))];
    p.add(egui::Shape::line(line.to_vec(), Stroke::new(2.0, cx.tint(cx.pad))));
    for at in &line[1..4] {
        p.circle_filled(*at, 3.0, INK);
    }
}

pub(super) fn effects(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>) {
    row(ui, |ui| {
        ui.vertical(|ui| {
            heading(ui, tr("Saturation"));
            list(app, ui, cx, "fx_sat_mode", "Saturation", 92.0);
        });
        knob(app, ui, cx, "fx_sat_drive", "Sat. Drive");
        knob(app, ui, cx, "fx_sat_out", "Output");
        knob(app, ui, cx, "fx_sat_mix", "Amount");
    });
    ui.add_space(3.0);
    row(ui, |ui| {
        ui.vertical(|ui| {
            ui.set_width(100.0);
            heading(ui, tr("Bitcrusher"));
        });
        knob(app, ui, cx, "fx_crush_bits", "Depth");
        knob(app, ui, cx, "fx_crush_rate", "Sampling");
        knob(app, ui, cx, "fx_crush_mix", "Amount");
    });
    ui.add_space(3.0);
    row(ui, |ui| {
        ui.vertical(|ui| {
            ui.set_width(100.0);
            heading(ui, tr("Chorus"));
        });
        knob(app, ui, cx, "fx_chorus_rate", "Rate");
        knob(app, ui, cx, "fx_chorus_depth", "Depth");
        knob(app, ui, cx, "fx_chorus_mix", "Amount");
    });
    ui.add_space(3.0);
    row(ui, |ui| {
        ui.vertical(|ui| {
            ui.set_width(100.0);
            heading(ui, tr("Delay"));
            switch(app, ui, cx, "fx_delay_pp", "Ping-Pong");
        });
        knob(app, ui, cx, "fx_delay_time", "Time");
        knob(app, ui, cx, "fx_delay_fb", "Feedback");
        knob(app, ui, cx, "fx_delay_mix", "Amount");
    });
}

pub(super) fn reverb(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>) {
    let now = cx.v("rv_type").round() as usize;
    row(ui, |ui| {
        for (i, name) in REVERBS.iter().enumerate() {
            if ui.selectable_label(i == now, tr(name)).clicked() {
                set(app, cx, "rv_type", i as f32);
            }
        }
    });
    ui.add_space(6.0);
    ui.add_enabled_ui(now > 0, |ui| knob(app, ui, cx, "rv_wet", "Level"));
    ui.separator();
    let response = cx.pads.get(cx.pad).and_then(|p| p.response).and_then(|id| app.engine.session().source(id)).map(|s| s.name.clone());
    row(ui, |ui| {
        if ui.button(tr("Load a Response...")).on_hover_text(tr("An audio file with the recorded sound of a room, a plate, a spring")).clicked()
            && let Some(path) = choose(app, "mix.pad_response", craft_audio::DECODE_EXTENSIONS)
        {
            pad_command(app, cx, "mix.pad_response", cx.pad, json!({"path": path}));
        }
        if response.is_some() && ui.button(tr("Clear")).clicked() {
            pad_command(app, cx, "mix.pad_response", cx.pad, json!({}));
        }
    });
    let shown = match (&response, now == REVERBS.len() - 1) {
        (Some(name), _) => crate::localized_format!("Response: {name}", name = name),
        (None, true) => tr("No response yet: load one to hear this reverb.").to_string(),
        (None, false) => String::new(),
    };
    ui.label(egui::RichText::new(shown).color(DIM));
}

const LOW: f32 = 20.0;
const HIGH: f32 = 20_000.0;
/// How far the graph goes up and down, in dB.
const TALL: f32 = 20.0;

pub(super) fn eq(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 128.0), Sense::hover());
    graph(app, ui, cx, view, r);
    ui.add_space(4.0);
    let band = view.band.min(BANDS - 1);
    let name = |what: &str| format!("eq{}_{what}", band + 1);
    row(ui, |ui| {
        switch(app, ui, cx, "eq_on", "EQ");
        for b in 0..BANDS {
            let label = crate::localized_format!("Band {n}", n = b + 1);
            if ui.selectable_label(b == band, (b + 1).to_string()).on_hover_text(label).clicked() {
                view.band = b;
            }
        }
        switch(app, ui, cx, &name("on"), "On");
        list(app, ui, cx, &name("type"), "Type", 104.0);
        if let Some(live) = &cx.live {
            let on = live.soloed_band(cx.pad) == Some(band);
            if ui.selectable_label(on, tr("Listen")).on_hover_text(tr("Hears this band alone. It is not saved.")).clicked() {
                live.solo_band(cx.pad, (!on).then_some(band));
            }
        }
    });
    if let Some(live) = &cx.live
        && live.soloed_band(cx.pad).is_some_and(|b| b != band)
    {
        live.solo_band(cx.pad, Some(band));
    }
    row(ui, |ui| {
        knob(app, ui, cx, &name("freq"), "Frequency");
        knob(app, ui, cx, &name("gain"), "Gain");
        knob(app, ui, cx, &name("q"), "Q");
    });
    row(ui, |ui| {
        ui.label(tr("Dynamics"));
        list(app, ui, cx, &name("dyn"), "Dynamics", 104.0);
    });
    if cx.v(&name("dyn")) >= 0.5 {
        row(ui, |ui| {
            for (what, label) in
                [("thr", "Threshold"), ("ratio", "Ratio"), ("att", "Attack"), ("rel", "Release"), ("knee", "Knee"), ("range", "Range")]
            {
                knob(app, ui, cx, &name(what), label);
            }
        });
    }
}

fn graph(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, r: Rect) {
    let bands: Vec<EqBand> = (0..BANDS).map(|b| band_of(cx.pad, b, |p| cx.ins.params.get(p.id).copied().unwrap_or(p.default))).collect();
    let rate = app.engine.session().sample_rate.hz() as f32;
    let x = |hz: f32| egui::remap(hz.max(LOW).ln(), LOW.ln()..=HIGH.ln(), r.x_range());
    let y = |db: f32| egui::remap_clamp(db, -TALL..=TALL, r.bottom()..=r.top());
    let p = ui.painter_at(r);
    p.rect_filled(r, 6.0, Color32::from_black_alpha(165));
    let line = Stroke::new(1.0, Color32::from_white_alpha(20));
    for hz in [50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0] {
        p.vline(x(hz), r.y_range(), line);
    }
    for db in [-12.0, 0.0, 12.0] {
        p.hline(r.x_range(), y(db), Stroke::new(1.0, Color32::from_white_alpha(if db == 0.0 { 60 } else { 20 })));
    }
    if let Some(live) = &cx.live {
        spectrum(&p, r, live, rate, &x);
    }
    let on = cx.v("eq_on") >= 0.5;
    let tint = cx.tint(cx.pad);
    let steps = (r.width() / 3.0) as usize;
    let curve = (0..=steps).map(|i| {
        let at = i as f32 / steps.max(1) as f32;
        let hz = egui::lerp(LOW.ln()..=HIGH.ln(), at).exp();
        pos2(egui::lerp(r.x_range(), at), y(response_db(&bands, hz, rate)))
    });
    p.add(egui::Shape::line(curve.collect(), Stroke::new(2.0, if on { tint } else { DIM })));
    for (b, band) in bands.iter().enumerate() {
        let gain =
            if band.kind == soundcraft_dsp::plugins::daft_mug::EqType::HighPass || band.kind == soundcraft_dsp::plugins::daft_mug::EqType::LowPass {
                0.0
            } else {
                band.gain_db
            };
        node(app, ui, cx, view, b, (r, pos2(x(band.freq), y(gain)), band.on && on));
    }
}

/// A band's handle on the graph: across for its frequency, up for its gain.
fn node(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, b: usize, (r, at, on): (Rect, egui::Pos2, bool)) {
    let resp = ui.interact(Rect::from_center_size(at, vec2(20.0, 20.0)), ui.scope_id().with(("daft_node", b)), Sense::click_and_drag());
    let name = crate::localized_format!("Band {n}", n = b + 1);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, view.band == b, &name));
    if resp.clicked() || resp.drag_started() {
        view.band = b;
    }
    if resp.dragged()
        && let Some(to) = resp.interact_pointer_pos()
    {
        let hz = egui::remap_clamp(to.x, r.x_range(), LOW.ln()..=HIGH.ln()).exp();
        let db = egui::remap_clamp(to.y, r.top()..=r.bottom(), TALL..=-TALL).clamp(-18.0, 18.0);
        for (what, v) in [("freq", hz), ("gain", db)] {
            if let Some(p) = pad_param(cx.pad, &format!("eq{}_{what}", b + 1)) {
                let step = format!("daft_node:{}:{}:{b}", cx.tid.0, cx.pad);
                let _ = app.engine.execute_merged("mix.instrument_param", &json!({"track": cx.tid.0, "param": p.id, "value": v}), &step);
            }
        }
    }
    let p = ui.painter();
    let fill = if on { cx.tint(cx.pad) } else { Color32::from_gray(90) };
    p.circle(at, 8.0, fill, Stroke::new(if view.band == b { 2.0 } else { 1.0 }, if view.band == b { Color32::WHITE } else { Color32::BLACK }));
    p.text(at, Align2::CENTER_CENTER, b + 1, crate::theme::bold(10.0), Color32::BLACK);
    crate::widgets::show_focus(p, Rect::from_center_size(at, vec2(18.0, 18.0)), &resp);
}

/// What the pad sounds like now, behind the curve.
fn spectrum(p: &egui::Painter, r: Rect, live: &soundcraft_dsp::plugins::daft_mug::Live, rate: f32, x: &impl Fn(f32) -> f32) {
    let (samples, _) = live.recent();
    if live.pad_silent(&samples) {
        return;
    }
    let size = samples.len();
    let db = soundcraft_dsp::spectrum::magnitude_db(&samples, size);
    let mut line: Vec<egui::Pos2> = Vec::new();
    for (k, level) in db.iter().enumerate().skip(1) {
        let at = x(soundcraft_dsp::spectrum::bin_hz(k, size, rate));
        if at > r.right() {
            break;
        }
        let y = egui::remap_clamp(*level, -90.0..=0.0, r.bottom()..=r.top());
        match line.last_mut() {
            Some(last) if at - last.x < 1.5 => last.y = last.y.min(y),
            _ => line.push(pos2(at, y)),
        }
    }
    p.add(egui::Shape::line(line, Stroke::new(1.0, CYAN.gamma_multiply(0.45))));
}
