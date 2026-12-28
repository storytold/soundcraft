//! The settings of the chosen pad: knobs on the first page, lines in its editor, with a value beside each that can be typed.

use super::style::{self, CYAN, DIM, INK, Look};
use super::word as tr;
use super::{Cx, View, choose, library, pad_command, set};
use crate::SoundApp;
use crate::panels::plugins::{ParamAt, edit_param};
use egui::{Align2, Color32, Rect, Sense, Stroke, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_dsp::ParamInfo;
use soundcraft_dsp::plugins::daft_mug::{REVERBS, pad_param};
use std::path::Path;

/// What a parameter is, without the pad it is of.
fn what(p: &ParamInfo) -> &str {
    p.id.get(6..).filter(|_| p.id.starts_with("pad")).unwrap_or(p.id)
}

/// A value as the window shows it.
fn shown(p: &ParamInfo, v: f32) -> String {
    let percent = |v: f32| format!("{:.0} %", v * 100.0);
    match what(p) {
        "gain" | "global_master" if v <= -60.0 => "-∞ dB".to_string(),
        "pitch" => format!("{v:.2} st"),
        "note" => format!("{v:.0}   ({})", soundcraft_midi::note_name(v.round().clamp(0.0, 127.0) as u8)),
        "choke" if v < 0.5 => tr("None").to_string(),
        "choke" => format!("{} {v:.0}", tr("Group")),
        "pan" if v.abs() < 0.005 => "C".to_string(),
        "pan" => format!("{} {}", if v < 0.0 { "L" } else { "R" }, percent(v.abs())),
        "velsens" | "sustain" | "loopstart" => percent(v),
        "velcurve" if v.abs() < 0.005 => tr("Linear").to_string(),
        "velcurve" => format!("{} {}", tr(if v > 0.0 { "Hard" } else { "Soft" }), percent(v.abs())),
        "fx_crush_bits" => format!("{v:.1} bits"),
        "fx_crush_rate" => format!("÷ {v:.1}"),
        w if w.starts_with("global_") && w.contains("voices") => format!("{v:.0}"),
        w if w.ends_with("_q") => format!("{v:.2}"),
        _ => p.format(v),
    }
}

/// A typed value. Shares are typed as a percentage, a side of the pan with L or R, a note by its number or its name.
fn typed(p: &ParamInfo, text: &str) -> Option<f32> {
    let digits: String = text.replace(',', ".").chars().filter(|c| c.is_ascii_digit() || ".-".contains(*c)).collect();
    let number = || digits.parse::<f32>().ok();
    match what(p) {
        "note" => (0..=127_u8)
            .find(|n| soundcraft_midi::note_name(*n).eq_ignore_ascii_case(text.trim()))
            .map(f32::from)
            .or_else(|| text.split_whitespace().next()?.parse().ok())
            .map(|n| p.clamp(n)),
        "pan" => {
            let low = text.trim().to_ascii_lowercase();
            let side = if low.starts_with('l') || low.starts_with('g') { -1.0 } else { 1.0 };
            if low.starts_with('c') { Some(0.0) } else { number().map(|n| p.clamp(side * n / 100.0)) }
        }
        "velsens" | "sustain" | "loopstart" | "velcurve" => number().map(|n| p.clamp(n / 100.0)),
        "choke" | "pitch" => number().map(|n| p.clamp(n)),
        w if w.ends_with("_q") || w.starts_with("fx_crush") => number().map(|n| p.clamp(n)),
        _ => p.parse(&text.replace(',', ".")),
    }
}

/// The five knobs of the first page, and beside them the mode and MIDI Learn.
pub(super) fn knobs(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, r: Rect) {
    let wide = r.width() / 3.0;
    let cell = |i: usize| Rect::from_min_size(r.min + vec2((i % 3) as f32 * wide, (i / 3) as f32 * 112.0), vec2(wide, 112.0));
    let colour = Color32::from_rgb;
    for (i, (id, name, cap)) in [
        ("gain", "Volume", colour(0xd9, 0x48, 0x3b)),
        ("pitch", "Pitch", colour(0x3b, 0x82, 0xd9)),
        ("pan", "Pan", colour(0x3f, 0xb0, 0x6a)),
        ("velsens", "Velocity", colour(0xe0, 0xb1, 0x3a)),
        ("note", "MIDI Note", colour(0xb9, 0xbc, 0xc4)),
    ]
    .into_iter()
    .enumerate()
    {
        if let Some(p) = pad_param(cx.pad, id) {
            turn(app, ui, cx, p, name, cell(i), cap);
        }
    }
    let c = cell(5).shrink2(vec2(4.0, 0.0));
    style::engraved(ui.painter(), pos2(c.center().x, c.top() + 8.0), Align2::CENTER_CENTER, &tr("Mode").to_uppercase(), 10.5);
    list(app, ui, cx, ("mode", "Mode"), Rect::from_min_size(c.min + vec2(0.0, 16.0), vec2(c.width(), 28.0)), Look::Metal);
    learn(ui, cx, Rect::from_min_size(c.min + vec2(0.0, 52.0), vec2(c.width(), 30.0)), Look::Metal);
}

/// Waits for the note that is to play the pad.
fn learn(ui: &Ui, cx: &Cx<'_>, r: Rect, look: Look) {
    let learning = cx.live.as_ref().is_some_and(|l| l.learning() == Some(cx.pad));
    let resp = style::button(ui, r, tr("MIDI Learn"), look, Some(learning), cx.live.is_some());
    if resp.on_hover_text(tr("Then play the note for this pad on the keyboard")).clicked()
        && let Some(live) = &cx.live
    {
        live.learn((!learning).then_some(cx.pad));
    }
}

fn turn(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, p: &'static ParamInfo, name: &str, r: Rect, cap: Color32) {
    let name = tr(name);
    style::engraved(ui.painter(), pos2(r.center().x, r.top() + 8.0), Align2::CENTER_CENTER, &name.to_uppercase(), 10.5);
    let round = Rect::from_min_max(pos2(r.left() + 2.0, r.top() + 16.0), pos2(r.right() - 2.0, r.bottom() - 25.0));
    let resp = ui.interact(round, ui.scope_id().with(("daft_knob", p.id)), Sense::click_and_drag());
    let v = cx.ins.params.get(p.id).copied().unwrap_or(p.default);
    let mut x = control(ui, p, name, &resp, v, None);
    style::knob(ui.painter(), round, p.to_normalized(x), cap);
    crate::widgets::show_focus(ui.painter(), round, &resp);
    let value = Rect::from_center_size(pos2(r.center().x, r.bottom() - 12.0), vec2(80.0, 22.0));
    if let Some(n) = style::value_box(ui, value, resp.id.with("value"), (name, &shown(p, x)), Look::Metal, true).and_then(|t| typed(p, &t)) {
        x = n;
    }
    apply(app, ui, cx, p, name, &resp, [v, x]);
}

/// A line for one of the pad's parameters: its name, the slider and the value.
pub(super) fn line(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, id: &str, (name, tip): (&str, &str), at: (Rect, f32), enabled: bool) {
    if let Some(p) = pad_param(cx.pad, id) {
        line_of(app, ui, cx, p, (name, tip), at, enabled);
    }
}

pub(super) fn line_of(
    app: &mut SoundApp,
    ui: &mut Ui,
    cx: &Cx<'_>,
    p: &'static ParamInfo,
    (name, tip): (&str, &str),
    (r, label): (Rect, f32),
    enabled: bool,
) {
    let name = tr(name);
    let ink = DIM.gamma_multiply(if enabled { 1.0 } else { 0.4 });
    style::fit(ui.painter(), r.with_max_x(r.left() + label - 6.0), egui::Align::Min, name, style::font(13.0), ink, 1);
    let track = Rect::from_min_max(pos2(r.left() + label + 8.0, r.top() + 4.0), pos2(r.right() - 108.0, r.bottom() - 4.0));
    let resp = ui.interact(
        track.expand2(vec2(8.0, 0.0)),
        ui.scope_id().with(("daft_line", p.id)),
        if enabled { Sense::click_and_drag() } else { Sense::hover() },
    );
    let v = cx.ins.params.get(p.id).copied().unwrap_or(p.default);
    let mut x = if enabled { control(ui, p, name, &resp, v, Some(track)) } else { v };
    style::slider(ui.painter(), track, p.to_normalized(x), enabled);
    crate::widgets::show_focus(ui.painter(), track, &resp);
    let value = Rect::from_min_max(pos2(r.right() - 92.0, r.top() + 6.0), pos2(r.right(), r.bottom() - 6.0));
    if let Some(n) = style::value_box(ui, value, resp.id.with("value"), (name, &shown(p, x)), Look::Glass, enabled).and_then(|t| typed(p, &t)) {
        x = n;
    }
    apply(app, ui, cx, p, name, &resp, [v, x]);
    if !tip.is_empty() && !resp.dragged() {
        resp.on_hover_text(tr(tip));
    }
}

/// Where the hand puts it: on a `track` where the pointer is, else as far as it is dragged. Ctrl goes finely, the arrow keys step,
/// and a double-click sets the default.
fn control(ui: &mut Ui, p: &'static ParamInfo, name: &str, resp: &egui::Response, v: f32, track: Option<Rect>) -> f32 {
    resp.widget_info(|| egui::WidgetInfo::slider(true, f64::from(v), name));
    crate::widgets::say_value(resp, || shown(p, v));
    let mut at = p.to_normalized(v);
    let fine = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
    // The place between two whole values while a drag goes on.
    let travel = resp.id.with("travel");
    let pressed = resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed());
    match (track, resp.interact_pointer_pos()) {
        (Some(track), Some(to)) if !fine && (pressed || resp.dragged()) => at = ((to.x - track.left()) / track.width()).clamp(0.0, 1.0),
        _ if resp.dragged() => {
            let d = resp.drag_delta();
            at = ui.data(|m| m.get_temp::<f32>(travel)).unwrap_or(at);
            at = (at + (d.x - d.y) * if fine { 0.0005 } else { 0.006 }).clamp(0.0, 1.0);
            ui.data_mut(|m| m.insert_temp(travel, at));
        }
        _ => {}
    }
    if resp.drag_stopped() {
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
    if resp.double_clicked() {
        return p.default;
    }
    if (at - p.to_normalized(v)).abs() < 1.0e-6 { v } else { p.clamp(p.from_normalized(at)) }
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
pub(super) fn list(app: &mut SoundApp, ui: &Ui, cx: &Cx<'_>, (id, name): (&str, &str), r: Rect, look: Look) {
    let Some(p) = pad_param(cx.pad, id) else { return };
    let all: Vec<String> = p.choices.iter().map(|c| tr(c).to_owned()).collect();
    if let Some(i) = style::combo(ui, r, tr(name), look, Some(cx.v(id).round().max(0.0) as usize), &all) {
        set(app, cx, id, i as f32);
    }
}

pub(super) fn switch(app: &mut SoundApp, ui: &Ui, cx: &Cx<'_>, (id, name, tip): (&str, &str, &str), r: Rect) {
    let on = cx.v(id) >= 0.5;
    let mut resp = style::button(ui, r, tr(name), Look::Glass, Some(on), true);
    if !tip.is_empty() {
        resp = resp.on_hover_text(tr(tip));
    }
    if resp.clicked() {
        set(app, cx, id, f32::from(u8::from(!on)));
    }
}

/// One row of a card, `i` rows of 36 down.
pub(super) fn row(r: Rect, i: usize) -> Rect {
    Rect::from_min_size(r.min + vec2(0.0, i as f32 * 36.0), vec2(r.width(), 36.0))
}

/// Tone, level and MIDI.
pub(super) fn tone(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, r: Rect) {
    let r = r.with_max_x(r.left() + r.width().min(760.0));
    let looping = cx.v("mode").round() == 3.0;
    for (i, (id, name, tip)) in [
        ("gain", "Volume", ""),
        ("pitch", "Pitch", ""),
        ("pan", "Pan", ""),
        ("velsens", "Velocity", ""),
        ("velcurve", "Velocity curve", "Hard asks for more strength to play loud, soft makes soft notes easier to hear."),
        ("note", "MIDI Note", ""),
        ("loopstart", "Loop: start", "In the Loop mode: the sample plays from its start, then goes round from here."),
        ("loopfade", "Loop: crossfade", "In the Loop mode: how long the end of the loop fades into its start, which hides the seam."),
        ("choke", "Choke group", "Pads of the same group cut each other, like an open and a closed hi-hat"),
    ]
    .into_iter()
    .enumerate()
    {
        line(app, ui, cx, id, (name, tip), (row(r, i), 122.0), looping || !id.starts_with("loop"));
    }
    let keys = row(r, 9).shrink2(vec2(0.0, 3.0));
    let help = "This pad plays on every free MIDI note, transposed from its own. The notes of your other loaded pads stay theirs.";
    switch(app, ui, cx, ("chromatic", "Chromatic mode (the whole keyboard)", help), keys.with_min_x(keys.left() + 122.0));
    let last = row(r, 10).shrink2(vec2(0.0, 3.0));
    ui.painter().text(last.left_center(), Align2::LEFT_CENTER, tr("Mode"), style::font(13.0), DIM);
    list(
        app,
        ui,
        cx,
        ("mode", "Mode"),
        Rect::from_min_max(pos2(last.left() + 122.0, last.top()), pos2(last.right() - 118.0, last.bottom())),
        Look::Glass,
    );
    learn(ui, cx, last.with_min_x(last.right() - 110.0), Look::Glass);
}

pub(super) fn envelope(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, r: Rect) {
    draw_envelope(ui, cx, r.with_max_y(r.top() + 180.0));
    let half = (r.width() - 20.0) / 2.0;
    let side = |right: bool| Rect::from_min_size(pos2(r.left() + if right { half + 20.0 } else { 0.0 }, r.top() + 190.0), vec2(half, 108.0));
    for (i, (id, name, tip)) in [
        ("attack", "Attack", "How the volume rises at each hit (0 = at once)"),
        ("decay", "Decay", "How it falls to the sustain level after the attack"),
        ("sustain", "Sustain", "The level that is held after the decay (100 % = no fall)"),
        ("release", "Release", "How it ends when the note is let go"),
        ("fadein", "Fade-in", "A fade at the START of the part that plays"),
        ("fadeout", "Fade-out", "A fade at the END of the part that plays"),
    ]
    .into_iter()
    .enumerate()
    {
        line(app, ui, cx, id, (name, tip), (row(side(i >= 3), i % 3), 100.0), true);
    }
}

/// The envelope of a hit, and under it the fades of the part that plays.
fn draw_envelope(ui: &Ui, cx: &Cx<'_>, r: Rect) {
    let p = ui.painter();
    style::glass(p, r, 12.0, INK, 0.0, 0.8);
    let inner = r.shrink2(vec2(16.0, 10.0));
    let split = inner.top() + inner.height() * 0.58;
    p.text(
        inner.min + vec2(0.0, 7.0),
        Align2::LEFT_CENTER,
        tr("ENVELOPE: at each hit, Attack, Decay, Sustain, Release"),
        style::strong(11.0),
        style::VIOLET,
    );
    let plot = Rect::from_min_max(pos2(inner.left(), inner.top() + 20.0), pos2(inner.right(), split - 4.0));
    let (a, d, s, l) = (cx.v("attack"), cx.v("decay"), cx.v("sustain"), cx.v("release"));
    let sum = (a + d + l).max(1.0);
    let part = |t: f32| 0.12 + 0.88 * t / sum;
    let ends = [0.0, part(a), part(a) + part(d), part(a) + part(d) + 0.30, part(a) + part(d) + 0.30 + part(l)];
    let x = |i: usize| plot.left() + plot.width() * ends[i] / ends[4];
    let y = |v: f32| egui::lerp(plot.bottom()..=plot.top(), v);
    let line = [pos2(x(0), y(0.0)), pos2(x(1), y(1.0)), pos2(x(2), y(s)), pos2(x(3), y(s)), pos2(x(4), y(0.0))];
    let mut mesh = egui::Mesh::default();
    for (i, at) in line.iter().enumerate() {
        mesh.colored_vertex(*at, style::VIOLET.gamma_multiply(0.30 * (plot.bottom() - at.y) / plot.height().max(1.0) + 0.02));
        mesh.colored_vertex(pos2(at.x, plot.bottom()), style::VIOLET.gamma_multiply(0.02));
        let k = i as u32 * 2;
        if i > 0 {
            mesh.add_triangle(k - 2, k - 1, k);
            mesh.add_triangle(k - 1, k, k + 1);
        }
    }
    p.add(mesh);
    p.hline(plot.x_range(), plot.bottom(), Stroke::new(1.0, DIM.gamma_multiply(0.5)));
    p.add(egui::Shape::line(line.to_vec(), Stroke::new(2.2, style::VIOLET)));
    for (i, name) in ["A".to_owned(), "D".into(), format!("S  {:.0} %", s * 100.0), "R".into()].into_iter().enumerate() {
        p.text(pos2((x(i) + x(i + 1)) / 2.0, plot.bottom() - 8.0), Align2::CENTER_CENTER, name, style::font(11.0), DIM);
    }
    p.text(
        pos2(inner.left(), split + 17.0),
        Align2::LEFT_CENTER,
        tr("PART THAT PLAYS: its fade-in and fade-out, apart from the attack"),
        style::strong(11.0),
        CYAN,
    );
    let bar = Rect::from_min_max(pos2(inner.left(), split + 29.0), pos2(inner.right(), inner.bottom()));
    let secs = cx.audio.as_ref().map_or(1.0, |a| a.frames() as f32 / a.buffer.sample_rate.max(1) as f32) * (cx.v("end") - cx.v("start")).abs();
    let wide = |ms: f32| bar.width() * (ms * 0.001 / secs.max(0.001)).clamp(0.0, 0.5);
    let (first, last) = (cx.v("fadein"), cx.v("fadeout"));
    let shape = vec![bar.left_bottom(), pos2(bar.left() + wide(first), bar.top()), pos2(bar.right() - wide(last), bar.top()), bar.right_bottom()];
    p.add(egui::Shape::convex_polygon(shape, CYAN.gamma_multiply(0.22), Stroke::new(2.0, CYAN)));
    p.text(bar.left_center() + vec2(8.0, 0.0), Align2::LEFT_CENTER, format!("{} {first:.0} ms", tr("Fade-in")), style::font(11.0), INK);
    p.text(bar.right_center() - vec2(8.0, 0.0), Align2::RIGHT_CENTER, format!("{} {last:.0} ms", tr("Fade-out")), style::font(11.0), INK);
}

/// Saturation, bitcrusher, chorus and delay, two by two.
pub(super) fn effects(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, r: Rect) {
    let wide = (r.width() - 22.0) / 2.0;
    let block = |i: usize| Rect::from_min_size(r.min + vec2((i % 2) as f32 * (wide + 22.0), (i / 2) as f32 * 190.0), vec2(wide, 172.0));
    type Lines = &'static [(&'static str, &'static str, &'static str)];
    let all: [(&str, Lines); 4] = [
        (
            "SATURATION",
            &[
                ("fx_sat_drive", "Drive", "Pushes the sound into the saturation"),
                ("fx_sat_out", "Output", "Makes up for the level after it"),
                ("fx_sat_mix", "Mix", "How much is the saturated sound"),
            ],
        ),
        (
            "BITCRUSHER",
            &[
                ("fx_crush_bits", "Bits", "16 is clean, 1 is ruined"),
                ("fx_crush_rate", "Sampling", "Fewer samples a second (1 = all, 32 = very rough)"),
                ("fx_crush_mix", "Mix", "0 % is off"),
            ],
        ),
        (
            "CHORUS",
            &[
                ("fx_chorus_mix", "Mix", "0 % is off"),
                ("fx_chorus_rate", "Rate", "How fast it moves"),
                ("fx_chorus_depth", "Depth", "How far it moves"),
            ],
        ),
        (
            "DELAY",
            &[
                ("fx_delay_mix", "Mix", "0 % is off"),
                ("fx_delay_time", "Time", "The time between two repeats"),
                ("fx_delay_fb", "Feedback", "How many repeats there are"),
            ],
        ),
    ];
    for (i, (title, lines)) in all.into_iter().enumerate() {
        let b = block(i);
        let p = ui.painter();
        p.text(b.min + vec2(0.0, 10.0), Align2::LEFT_CENTER, tr(title), style::strong(12.0), CYAN);
        p.hline(b.x_range(), b.top() + 24.0, Stroke::new(1.0, style::white(0.10)));
        let b = b.with_min_y(b.top() + 28.0);
        let box_at = |k: usize| Rect::from_min_size(row(b, k).min + vec2(98.0, 4.0), vec2((b.width() - 98.0).min(200.0), 28.0));
        if i == 0 {
            list(app, ui, cx, ("fx_sat_mode", "Saturation"), box_at(0), Look::Glass);
        }
        for (k, (id, name, tip)) in lines.iter().enumerate() {
            line(app, ui, cx, id, (name, tip), (row(b, k + usize::from(i == 0)), 90.0), true);
        }
        if i == 3 {
            switch(app, ui, cx, ("fx_delay_pp", "Ping-pong", "The repeats go from side to side"), box_at(3));
        }
    }
}

/// The pad's reverb: a room of its own, or a recorded one.
pub(super) fn reverb(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, r: Rect) {
    let now = cx.v("rv_type").round() as usize;
    let own = REVERBS.len() - 1;
    let response = cx.pads.get(cx.pad).and_then(|p| p.response).and_then(|id| app.engine.session().source(id)).map(|s| s.name.clone());
    let files = view.library.responses(app.uptime).to_vec();
    let mut names: Vec<String> = std::iter::once("No reverb").chain(REVERBS[1..own].iter().copied()).map(|n| tr(n).to_owned()).collect();
    names.extend(files.iter().map(|f| f.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()));
    let stem = |n: &str| Path::new(n).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut chosen = Some(now);
    if now == own {
        chosen = response.as_ref().map(|n| {
            names.iter().skip(own).position(|x| *x == stem(n)).map(|i| i + own).unwrap_or_else(|| {
                // One from elsewhere stays in the list.
                names.push(stem(n));
                names.len() - 1
            })
        });
    }
    let at = Rect::from_min_size(r.min + vec2(0.0, 3.0), vec2(320.0, 34.0));
    if let Some(i) = style::combo(ui, at, tr("Impulse response"), Look::Glass, chosen, &names) {
        if i < own {
            set(app, cx, "rv_type", i as f32);
        } else if let Some(f) = files.get(i - own) {
            pad_command(app, cx, "mix.pad_response", cx.pad, json!({"path": f}));
        }
    }
    let import = Rect::from_min_size(pos2(at.right() + 10.0, at.top()), vec2(190.0, 34.0));
    let resp = style::button(ui, import, tr("Import a Response..."), Look::Glass, None, true);
    if resp.on_hover_text(tr("An audio file with the recorded sound of a room, a plate, a spring. It is copied to the list.")).clicked()
        && let Some(path) = choose(app, "mix.pad_response", craft_audio::DECODE_EXTENSIONS)
    {
        let kept = library::keep_response(view, &path).map_or(path, |p| p.to_string_lossy().into_owned());
        pad_command(app, cx, "mix.pad_response", cx.pad, json!({"path": kept}));
    }
    let wet = Rect::from_min_size(r.min + vec2(0.0, 48.0), vec2(r.width().min(760.0), 36.0));
    line(app, ui, cx, "rv_wet", ("Wet", "How much reverb is mixed with the sound"), (wet, 60.0), now > 0);
    let said = match (&response, now == own) {
        (Some(name), true) => crate::localized_format!("Response: {name}", name = name),
        (None, true) => tr("No response yet: load one to hear this reverb.").to_string(),
        _ => String::new(),
    };
    ui.painter().text(r.min + vec2(0.0, 104.0), Align2::LEFT_CENTER, said, style::font(12.0), DIM);
}

/// The sample's tempo and the one it plays at.
pub(super) fn tempo(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, r: Rect) {
    let held = cx.pads.get(cx.pad).filter(|p| p.source.is_some());
    let (own, target) = held.map_or((0.0, 0.0), |p| (p.bpm, p.target_bpm));
    let on = held.is_some() && !cx.missing(app, cx.pad);
    let info = if held.is_none() {
        tr("Load a sample to find its tempo.").to_owned()
    } else if own <= 0.0 {
        tr("Tempo not found (a single sound?): type it in.").to_owned()
    } else if target > 0.0 && (target - own).abs() > 0.01 {
        crate::localized_format!(
            "Sample tempo: {own} BPM   →   plays at {target} BPM ({ratio} times as long)",
            own = format!("{own:.1}"),
            target = format!("{target:.1}"),
            ratio = format!("{:.2}", own / target)
        )
    } else {
        crate::localized_format!("Sample tempo: {own} BPM", own = format!("{own:.1}"))
    };
    ui.painter().text(r.min + vec2(0.0, 12.0), Align2::LEFT_CENTER, info, style::strong(13.0), CYAN);
    let id = ui.scope_id().with(("daft_tempo", cx.pad));
    let shown = [
        if own > 0.0 { own } else { 120.0 },
        if target > 0.0 {
            target
        } else if own > 0.0 {
            own
        } else {
            120.0
        },
    ];
    let mut now = ui.data(|d| d.get_temp::<[f64; 2]>(id)).unwrap_or(shown);
    let line = |i: usize| Rect::from_min_size(r.min + vec2(0.0, 32.0 + i as f32 * 44.0), vec2(r.width(), 36.0));
    let mut give = None;
    let mut busy = false;
    for (i, name) in ["Sample tempo", "Target tempo"].into_iter().enumerate() {
        let room = if i == 0 { 260.0 } else { 440.0 };
        let at = line(i).with_max_x(r.left() + (r.width() - room).clamp(260.0, 540.0));
        busy |= bpm(ui, (cx.pad, i), tr(name), at, &mut now[i], on);
    }
    let mut x = r.left() + (r.width() - 260.0).clamp(260.0, 540.0) + 12.0;
    let mut key = |ui: &Ui, i: usize, wide: f32, name: &str, tip: &str, can: bool| {
        let at = Rect::from_min_size(pos2(x, line(i).top() + 3.0), vec2(wide, 30.0));
        x += wide + 6.0;
        style::button(ui, at, tr(name), Look::Glass, None, can).on_hover_text(tr(tip)).clicked()
    };
    if key(ui, 0, 100.0, "Detect", "Finds the sample's tempo. It works on loops, not on single sounds.", on) {
        give = Some(json!({"detect": true}));
    }
    if key(ui, 0, 60.0, "÷ 2", "Halves the sample's tempo, when twice the right one was found", on && own > 0.0) {
        give = Some(json!({"bpm": own / 2.0}));
    }
    if key(ui, 0, 60.0, "× 2", "Doubles the sample's tempo, when half the right one was found", on && own > 0.0) {
        give = Some(json!({"bpm": own * 2.0}));
    }
    let mut x = r.left() + (r.width() - 440.0).clamp(260.0, 540.0) + 12.0;
    let mut key = |ui: &Ui, wide: f32, name: &str, tip: &str, can: bool| {
        let at = Rect::from_min_size(pos2(x, line(1).top() + 3.0), vec2(wide, 30.0));
        x += wide + 6.0;
        style::button(ui, at, tr(name), Look::Glass, None, can).on_hover_text(tr(tip)).clicked()
    };
    let song = app.engine.session().tempo.tempo_at_tick(0);
    if key(ui, 150.0, "Session Tempo", "Plays the sample at the tempo of the session", on) {
        give = Some(json!({"bpm": now[0], "target": song}));
    }
    if key(ui, 110.0, "Apply", "Works out the sample at the target tempo. The pitch does not change, nor does the file.", on) {
        give = Some(json!({"bpm": now[0], "target": now[1]}));
    }
    if key(ui, 150.0, "Restore Original", "Back to the sample's own tempo", on && target > 0.0) {
        give = Some(json!({"bpm": now[0], "target": 0}));
    }
    ui.painter().text(r.min + vec2(0.0, 128.0), Align2::LEFT_CENTER, tr("From half to double the sample's tempo."), style::font(12.0), DIM);
    if let Some(p) = give {
        pad_command(app, cx, "mix.pad_tempo", cx.pad, p);
        ui.data_mut(|d| d.remove::<[f64; 2]>(id));
    } else if busy || now != shown {
        ui.data_mut(|d| d.insert_temp(id, now));
    }
}

/// A line for a tempo from 40 to 240. True while the hand is on it.
fn bpm(ui: &mut Ui, key: (usize, usize), name: &str, r: Rect, v: &mut f64, enabled: bool) -> bool {
    style::fit(ui.painter(), r.with_max_x(r.left() + 116.0), egui::Align::Min, name, style::font(13.0), DIM, 1);
    let track = Rect::from_min_max(pos2(r.left() + 128.0, r.top() + 4.0), pos2(r.right() - 106.0, r.bottom() - 4.0));
    let sense = if enabled { Sense::click_and_drag() } else { Sense::hover() };
    let resp = ui.interact(track.expand2(vec2(8.0, 0.0)), ui.scope_id().with(("daft_bpm", key)), sense);
    resp.widget_info(|| egui::WidgetInfo::slider(enabled, *v, name));
    if let Some(to) = resp.interact_pointer_pos().filter(|_| resp.is_pointer_button_down_on()) {
        let at = f64::from(((to.x - track.left()) / track.width()).clamp(0.0, 1.0));
        *v = ((40.0 + at * 200.0) * 10.0).round() / 10.0;
    }
    if resp.has_focus() {
        for (key, by) in [(egui::Key::ArrowRight, 0.1), (egui::Key::ArrowLeft, -0.1)] {
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key)) {
                *v = (*v + by).clamp(40.0, 240.0);
            }
        }
    }
    style::slider(ui.painter(), track, ((*v - 40.0) / 200.0) as f32, enabled);
    crate::widgets::show_focus(ui.painter(), track, &resp);
    let value = Rect::from_min_max(pos2(r.right() - 90.0, r.top() + 6.0), pos2(r.right(), r.bottom() - 6.0));
    if let Some(n) = style::value_box(ui, value, resp.id.with("value"), (name, &format!("{v:.1} BPM")), Look::Glass, enabled)
        .and_then(|t| t.replace(',', ".").chars().filter(|c| c.is_ascii_digit() || *c == '.').collect::<String>().parse::<f64>().ok())
    {
        *v = n.clamp(40.0, 240.0);
    }
    resp.is_pointer_button_down_on()
}
