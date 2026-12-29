//! RELAY's plugin window: which outputs of the audio device the track goes out on and which inputs it comes back on, the
//! levels, the round trip and its measurement, and what the unit is, with notes and a photo of its knobs.
//!
//! Every change goes through `mix.insert_params`, `mix.relay_describe` and `mix.relay_measured`, so it undoes and scripts
//! like any edit.

use crate::SoundApp;
use crate::localization::text as tr;
use crate::relay::{Stage, State};
use crate::theme::{Tokens, bold, mono};
use egui::{Align2, Rect, RichText, Ui, vec2};
use serde_json::json;
use soundcraft_dsp::PluginInfo;
use soundcraft_dsp::plugins::relay::{Route, Wiring};
use soundcraft_engine::cmd::relay::Unit;
use soundcraft_model::{Insert, TrackId};

pub(super) const WIDTH: f32 = 460.0;
const LOGO: &[u8] = include_bytes!("../../../../assets/relay/relay-256.png");
/// The longest side of the photo as it is kept in memory, in pixels.
const PHOTO: u32 = 900;

/// A picture from a file or the app, once for each path. `None` when it can't be read.
#[derive(Clone)]
struct Picture(String, Option<egui::TextureHandle>);

fn picture(ui: &Ui, id: egui::Id, name: &str, read: impl FnOnce() -> Option<image::DynamicImage>) -> Option<egui::TextureHandle> {
    if let Some(Picture(of, shown)) = ui.data(|d| d.get_temp::<Picture>(id))
        && of == name
    {
        return shown;
    }
    let texture = read().map(|img| {
        let img = if img.width().max(img.height()) > PHOTO { img.thumbnail(PHOTO, PHOTO) } else { img }.to_rgba8();
        let size = [img.width() as usize, img.height() as usize];
        ui.ctx().load_texture(name, egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()), egui::TextureOptions::LINEAR)
    });
    ui.data_mut(|d| d.insert_temp(id, Picture(name.to_owned(), texture.clone())));
    texture
}

/// RELAY's logo, `size` points wide.
pub(crate) fn logo(ui: &mut Ui, size: f32) {
    if let Some(t) = picture(ui, egui::Id::unique("relay_logo"), "relay", || image::load_from_memory(LOGO).ok()) {
        ui.add(egui::Image::new(&t).fit_to_exact_size(vec2(size, size)).alt_text("RELAY"));
    }
}

/// "3-4", or "3" for one channel: device channels are counted from 1.
fn channels(first: usize, width: usize) -> String {
    if width > 1 { format!("{}-{}", first + 1, first + width) } else { (first + 1).to_string() }
}

/// A list of device channels, `width` at a time, of the `there` that the device has. The channel now chosen is in it also
/// when this device doesn't have it. Returns a new choice: the parameter's value.
fn channel_menu(ui: &mut Ui, salt: &str, label: egui::Id, now: Option<usize>, width: usize, there: usize) -> Option<f32> {
    let mut picked = None;
    let missing = now.is_some_and(|first| first + width > there);
    let mut shown = now.map_or_else(|| tr("None").to_owned(), |first| channels(first, width));
    if missing && there > 0 {
        shown = crate::localized_format!("{channels} (not on this device)", channels = shown);
    }
    let menu = egui::ComboBox::from_id_salt(salt).width(150.0).selected_text(shown).show_ui(ui, |ui| {
        if ui.selectable_label(now.is_none(), tr("None")).clicked() {
            picked = Some(0.0);
        }
        // Pairs start on odd channels; one channel can be any.
        for first in (0..there).step_by(width.max(1)).filter(|first| first + width <= there) {
            if ui.selectable_label(now == Some(first), channels(first, width)).clicked() {
                picked = Some((first + 1) as f32);
            }
        }
    });
    menu.response.labelled_by(label);
    picked
}

pub(super) fn show(app: &mut SoundApp, ui: &mut Ui, tid: TrackId, slot: usize, info: &PluginInfo, ins: &Insert) {
    let t = Tokens::current();
    ui.set_min_width(WIDTH - 24.0);
    let session = app.engine.session();
    let width = session.track(tid).map_or(2, |tr| soundcraft_mix::strip_processing_format(tr, soundcraft_mix::main_channels(session)).channels());
    let route = Route::of(|id| ins.params.get(id).copied());
    // The window's own copy of the insert leaves its state out.
    let unit = session.track(tid).and_then(|tr| tr.mixer.inserts.get(slot)?.as_ref()).map(soundcraft_engine::cmd::relay::unit).unwrap_or_default();
    ui.horizontal(|ui| {
        logo(ui, 56.0);
        ui.vertical(|ui| {
            ui.label(RichText::new("RELAY").font(bold(18.0)));
            let label = ui.label(RichText::new(tr("Outboard unit")).color(t.text_dim));
            let mut device = unit.device.clone();
            let field =
                ui.add(egui::TextEdit::singleline(&mut device).hint_text(tr("Name of the compressor, reverb…")).desired_width(330.0).char_limit(200));
            if field.labelled_by(label.id).changed() {
                describe(app, tid, slot, json!({"device": device}));
            }
        });
    });
    configurations(app, ui, (tid, slot), info, ins, &unit);
    ui.separator();
    let (outputs, inputs) = app.relay_channels();
    let mut set = Vec::new();
    egui::Grid::new(("relay_routes", tid.0, slot)).num_columns(4).spacing(vec2(10.0, 6.0)).show(ui, |ui| {
        let label = ui.label(tr("Send to Output"));
        set.extend(channel_menu(ui, "relay_send", label.id, route.send, route.send_width(width), outputs).map(|v| ("send_to", v)));
        let label = ui.label(tr("Return from Input"));
        set.extend(channel_menu(ui, "relay_return", label.id, route.ret, route.return_width(width), inputs).map(|v| ("return_from", v)));
        ui.end_row();
        let label = ui.label(tr("Wiring"));
        let names = info.param("wiring").map_or(&[][..], |p| p.choices);
        let at = match route.wiring {
            Wiring::Track => 0,
            Wiring::Mono => 1,
            Wiring::MonoToStereo => 2,
        };
        let menu = egui::ComboBox::from_id_salt("relay_wiring").width(150.0).selected_text(names.get(at).map_or("", |n| tr(n))).show_ui(ui, |ui| {
            for (i, name) in names.iter().enumerate() {
                if ui.selectable_label(i == at, tr(name)).clicked() {
                    set.push(("wiring", i as f32));
                }
            }
        });
        menu.response.labelled_by(label.id);
        let mut turned = ins.params.get("invert").is_some_and(|v| *v >= 0.5);
        if crate::widgets::checkbox(ui, &mut turned, tr("Phase Invert")).changed() {
            set.push(("invert", f32::from(u8::from(turned))));
        }
        ui.end_row();
    });
    for (id, value) in set {
        let _ = app.run("mix.insert_params", json!({"track": tid.0, "slot": slot, "params": {id: value}}));
    }
    if let Some(warning) = warning(app, &route, width, outputs, inputs) {
        ui.label(RichText::new(warning).color(t.text).strong());
    }
    ui.add_space(4.0);
    meters(ui, tid, slot, &route, width);
    ui.add_space(4.0);
    egui::Grid::new(("relay_levels", tid.0, slot)).num_columns(3).show(ui, |ui| {
        let at = super::plugins::ParamAt { tid, slot, instrument: false, plugin: &ins.plugin };
        for p in info.params.iter().filter(|p| matches!(p.id, "send_gain" | "return_gain" | "mix")) {
            let v = ins.params.get(p.id).copied().unwrap_or(p.default);
            let label = ui.label(tr(p.name));
            let mut wide = f64::from(v);
            let slider = crate::widgets::FineSlider::new(&mut wide, f64::from(p.min)..=f64::from(p.max)).id_salt(p.id).show_value(false);
            let resp = slider.default_value(f64::from(p.default)).show(ui).labelled_by(label.id);
            let x = super::plugins::edit_param(app, ui, &at, p, tr(p.name), [v, wide as f32], Some(None));
            crate::widgets::say_value(&resp, || p.format(x));
            ui.end_row();
        }
    });
    ui.separator();
    round_trip(app, ui, (tid, slot), ins, &route);
    ui.separator();
    notes(app, ui, tid, slot, &unit);
}

/// The configurations kept for the person's units, one for each: to recall, save and delete.
fn configurations(app: &mut SoundApp, ui: &mut Ui, (tid, slot): (TrackId, usize), info: &PluginInfo, ins: &Insert, unit: &Unit) {
    let Some(dir) = super::plugins::preset_dir(app, info.id) else { return };
    let mut names = super::plugins::preset_names(&dir);
    names.sort_by_key(|n| n.to_lowercase());
    let chosen = names.contains(&ins.preset).then(|| ins.preset.clone());
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let label = ui.label(tr("Configuration"));
        let shown = chosen.clone().unwrap_or_else(|| tr(if names.is_empty() { "None saved" } else { "Choose…" }).to_owned());
        let menu = egui::ComboBox::from_id_salt("relay_configuration").width(170.0).selected_text(shown).show_ui(ui, |ui| {
            for name in &names {
                if ui.selectable_label(chosen.as_ref() == Some(name), name).clicked() {
                    recall(app, (tid, slot), info, &dir, name);
                }
            }
        });
        menu.response.labelled_by(label.id);
        // One saved before is brought up to date; a new one is named after the unit.
        let name = if unit.device.trim().is_empty() { chosen.clone().unwrap_or_default() } else { unit.device.clone() };
        let save = ui.add_enabled(!name.trim().is_empty(), egui::Button::new(tr("Save")));
        let save = save.on_hover_text(tr("Saves the outputs, inputs, levels, round trip, notes and photo under the name of the unit"));
        if save.on_disabled_hover_text(tr("Type the name of the unit first")).clicked() {
            keep(app, (tid, slot), &dir, &name, ins, unit);
        }
        if ui.add_enabled(chosen.is_some(), egui::Button::new(tr("Delete"))).clicked()
            && let Some(name) = &chosen
        {
            let gone = super::plugins::preset_file(&dir, name, true).and_then(std::fs::remove_file);
            app.ui.say(match gone {
                Ok(()) => crate::localized_format!("Deleted configuration {name}", name = name),
                Err(e) => e.to_string(),
            });
        }
    });
}

fn keep(app: &mut SoundApp, (tid, slot): (TrackId, usize), dir: &std::path::Path, name: &str, ins: &Insert, unit: &Unit) {
    let setup = ins.params.get(soundcraft_engine::cmd::relay::SETUP).copied();
    let params = super::plugins::preset_params(&ins.params);
    let body = json!({"format": "soundcraft-plugin-preset", "plugin": ins.plugin, "params": params, "setup": setup, "unit": unit});
    match super::plugins::save_preset_as(dir, name, &body) {
        Ok(clean) => {
            let _ = app.run("mix.insert_params", json!({"track": tid.0, "slot": slot, "params": {}, "preset": clean}));
            app.ui.say(crate::localized_format!("Saved configuration {name}", name = clean));
        }
        Err(e) => app.ui.say(crate::localized_format!("Could not save the preset: {e}", e = e)),
    }
}

/// Sets the insert as the configuration has it, in one undo step. Its round trip counts as measured only with the devices and
/// buffers it was measured with.
fn recall(app: &mut SoundApp, (tid, slot): (TrackId, usize), info: &PluginInfo, dir: &std::path::Path, name: &str) {
    let read = super::plugins::preset_file(dir, name, false).and_then(std::fs::read_to_string);
    let kept: serde_json::Value = match read.map_err(|e| e.to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string())) {
        Ok(kept) => kept,
        Err(e) => return app.ui.say(e),
    };
    let params = kept["params"].as_object().map(|p| super::plugins::recallable(info, p)).unwrap_or_default();
    let latency = params.get("latency").and_then(serde_json::Value::as_f64).unwrap_or(0.0).round() as u64;
    let unit: Unit = serde_json::from_value(kept["unit"].clone()).unwrap_or_default();
    let mut steps = vec![
        ("mix.insert_params", json!({"track": tid.0, "slot": slot, "params": params, "preset": name})),
        ("mix.relay_describe", json!({"track": tid.0, "slot": slot, "device": unit.device, "notes": unit.notes, "photo": unit.photo})),
    ];
    if let Some(setup) = kept["setup"].as_f64() {
        steps.push(("mix.relay_measured", json!({"track": tid.0, "slot": slot, "latency": latency, "setup": setup})));
    }
    app.engine.end_merge();
    for (id, step) in steps {
        if let Err(e) = app.engine.execute_merged(id, &step, "relay_configuration") {
            app.ui.say(crate::localization::error_text(&e.to_string()));
        }
    }
    app.engine.end_merge();
}

/// One of the meters as it is shown: it rises at once and falls slowly, with its highest held.
#[derive(Clone, Copy, Default)]
struct Shown {
    level: [f32; 2],
    hold: [f32; 2],
    most: f32,
    over: bool,
}

impl Shown {
    fn take(&mut self, now: [f32; 2], over: bool, dt: f32) {
        // 24 dB a second, and the line at the highest at a quarter of that.
        let (fall, slow) = (10f32.powf(-24.0 * dt / 20.0), 10f32.powf(-6.0 * dt / 20.0));
        for c in 0..2 {
            self.level[c] = now[c].max(self.level[c] * fall);
            self.hold[c] = now[c].max(self.hold[c] * slow);
        }
        self.most = self.most.max(now[0]).max(now[1]);
        self.over |= over;
    }
}

/// The levels to set the unit by, side by side on one scale: what goes to it, what comes back, and the mix of both that goes
/// on in the track. Over each its highest peak; its light stays lit once it was over: at the device's converters for the first
/// two.
fn meters(ui: &mut Ui, tid: TrackId, slot: usize, route: &Route, width: usize) {
    const H: f32 = 168.0;
    let t = Tokens::current();
    let id = egui::Id::unique(("relay_meters", tid.0, slot));
    let mut shown: [Shown; 3] = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    let dt = ui.input(|i| i.stable_dt).min(0.25);
    let live = soundcraft_dsp::plugins::relay::live(tid.0, slot);
    let p = live.as_ref().map(|l| l.take()).unwrap_or_default();
    let over = |v: [f32; 2]| v[0] >= 1.0 || v[1] >= 1.0;
    for (s, (now, over)) in shown.iter_mut().zip([(p.send, over(p.send)), (p.ret, p.input >= 0.999), (p.out, over(p.out))]) {
        s.take(now, over, dt);
    }
    if live.is_some() {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
    }
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width().max(WIDTH - 24.0), H), egui::Sense::hover());
    crate::widgets::inset(ui.painter(), r, t.strip_section);
    let column = (r.width() - 12.0) / 3.0;
    let columns = [("SEND", route.send_width(width)), ("RETURN", route.return_width(width)), ("MIX", width)];
    for (k, ((title, n), s)) in columns.into_iter().zip(&mut shown).enumerate() {
        let c = Rect::from_min_size(r.min + vec2(6.0 + column * k as f32, 5.0), vec2(column, r.height() - 10.0));
        let n = n.clamp(1, 2);
        let p = ui.painter().clone();
        p.text(c.center_top(), Align2::CENTER_TOP, tr(title), bold(10.5), t.section_label);
        let most = if s.most > 0.0 { format!("{:.1}", 20.0 * s.most.log10()) } else { "–".to_owned() };
        let read = Rect::from_center_size(egui::pos2(c.center().x, c.min.y + 25.0), vec2(74.0, 16.0));
        crate::widgets::inset(&p, read, t.counter_bg);
        p.text(read.center(), Align2::CENTER_CENTER, format!("{most} dBFS"), bold(10.0), if s.over { t.meter_red } else { t.counter_text });
        let bars = Rect::from_min_max(egui::pos2(c.center().x - 22.0, read.max.y + 5.0), egui::pos2(c.center().x + 26.0, c.max.y));
        let one = (bars.width() - (n as f32 - 1.0)) / n as f32;
        for b in 0..n {
            let at = Rect::from_min_size(bars.min + vec2(b as f32 * (one + 1.0), 0.0), vec2(one, bars.height()));
            crate::widgets::meter(ui, at, s.level[b], s.hold[b], s.over);
        }
        crate::widgets::meter_scale(&p, bars, bars.min.x - 1.0, t.text_dim);
        let named = ui.interact(c, id.with(k), egui::Sense::click());
        let said = format!("{}: {most} dBFS", tr(title));
        named.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &said));
        if named.on_hover_text(tr("The highest peak. Click: start again")).clicked() {
            *s = Shown::default();
        }
    }
    ui.data_mut(|d| d.insert_temp(id, shown));
}

/// What keeps the insert from working as it is set, the first thing only.
fn warning(app: &SoundApp, route: &Route, width: usize, outputs: usize, inputs: usize) -> Option<String> {
    let (sends, returns) = route.needs(width);
    if app.player().is_none_or(|p| p.silent) {
        return Some(tr("No audio device is open: RELAY needs one with inputs and outputs.").into());
    }
    if sends > outputs || returns > inputs {
        return Some(crate::localized_format!(
            "This audio device has {outputs} outputs and {inputs} inputs. On Windows, an ASIO driver usually gives all of them (Setup › Playback Engine).",
            outputs = outputs,
            inputs = inputs
        ));
    }
    let s = app.engine.session();
    let main = s.outputs.first().map_or(0, |p| usize::from(p.first_channel));
    let first = route.send?;
    (first < main + soundcraft_mix::main_channels(s) && sends > main)
        .then(|| tr("These outputs also play the main mix: choose others, or the unit gets the whole mix back.").into())
}

fn round_trip(app: &mut SoundApp, ui: &mut Ui, (tid, slot): (TrackId, usize), ins: &Insert, route: &Route) {
    let t = Tokens::current();
    let rate = app.engine.session().sample_rate.as_f64();
    let held = ins.params.get("latency").copied().unwrap_or(0.0);
    let state = app.relay_state(tid, slot, ins);
    ui.horizontal(|ui| {
        let ready = route.send.is_some() && route.ret.is_some() && ins.active && !ins.bypass && !matches!(state, State::Measuring(_));
        let button = ui.add_enabled(ready, egui::Button::new(tr("Measure the Round Trip")));
        let button = button.on_hover_text(tr("Plays a short burst of noise through the unit and listens for it. Lower your monitors first."));
        if button.on_disabled_hover_text(tr("Choose an output and an input first")).clicked() {
            app.measure_relay(tid, slot);
        }
        let label = ui.label(tr("Round Trip"));
        let mut samples = held;
        let field = ui.add(egui::DragValue::new(&mut samples).range(0.0..=soundcraft_dsp::plugins::relay::MAX_ROUND_TRIP as f32).max_decimals(0));
        if field.labelled_by(label.id).changed() && samples.round() != held {
            app.set_relay_latency(tid, slot, samples);
        }
        ui.label(
            RichText::new(crate::localized_format!("samples · {ms} ms", ms = format!("{:.2}", f64::from(held) * 1000.0 / rate))).font(mono(11.0)),
        );
    });
    match state {
        State::Measuring(share) => {
            ui.add(egui::ProgressBar::new(share).text(tr("Measuring…")));
        }
        State::Never if route.send.is_some() && route.ret.is_some() => {
            ui.label(RichText::new(tr("Not measured yet: until then the return comes late.")).strong());
        }
        State::Stale => {
            ui.label(RichText::new(tr("The audio device or its buffer changed since the last measurement: measure again.")).strong());
        }
        State::Never | State::Measured => {}
    }
    // The buffer counts twice, on the way out and back: it is most of what the unit doesn't take itself.
    if let Some(buffer) = app.player().and_then(|p| p.device_buffer_running.or(p.device_buffer)).filter(|n| *n > 128) {
        let hint = crate::localized_format!(
            "The audio device's buffer is {buffer} samples: a smaller one shortens the round trip (Setup › Playback Engine).",
            buffer = buffer
        );
        ui.label(RichText::new(hint).small().color(t.text_dim));
    }
    let said = match &app.relay.said {
        Some((at, stage)) if *at == (tid, slot) => match stage {
            Stage::Found { samples, inverted, gain_db } => {
                let mut said =
                    crate::localized_format!("Found: {samples} samples, level {gain} dB.", samples = samples, gain = format!("{gain_db:+.1}"));
                if *inverted {
                    said.push(' ');
                    said.push_str(tr("The unit turns the phase over: RELAY turns it back."));
                }
                Some(said)
            }
            Stage::Nothing => Some(tr("Nothing came back. Check the cables, the levels and that the unit is on and not muted.").into()),
            Stage::NotRun => Some(tr("The measurement did not run: the audio device doesn't answer.").into()),
        },
        _ => None,
    };
    if let Some(said) = said {
        let said = ui.label(RichText::new(said).color(t.text_dim));
        ui.ctx().accesskit_node_builder(said.id, |node| node.set_live(egui::accesskit::Live::Polite));
    }
}

fn notes(app: &mut SoundApp, ui: &mut Ui, tid: TrackId, slot: usize, unit: &Unit) {
    let label = ui.label(tr("Notes on the settings"));
    let mut notes = unit.notes.clone();
    let field = egui::TextEdit::multiline(&mut notes).desired_rows(3).desired_width(f32::INFINITY).char_limit(10_000);
    if ui.add(field.hint_text(tr("Input 5, ratio 4:1, fast release…"))).labelled_by(label.id).changed() {
        describe(app, tid, slot, json!({"notes": notes}));
    }
    ui.horizontal(|ui| {
        let can_pick = app.services.pick_open.is_some();
        if ui.add_enabled(can_pick, egui::Button::new(tr("Photo of the Settings…"))).clicked()
            && let Some(path) = app.services.pick_open.as_ref().and_then(|pick| pick("mix.relay_describe", &["jpg", "jpeg", "png"]))
        {
            match crate::dialogs::unicode(&path) {
                Ok(path) => describe(app, tid, slot, json!({"photo": path})),
                Err(e) => app.ui.say(crate::localization::error_text(&e.to_string())),
            }
        }
        if !unit.photo.is_empty() && ui.button(tr("Remove Photo")).clicked() {
            describe(app, tid, slot, json!({"photo": ""}));
        }
    });
    if unit.photo.is_empty() {
        return;
    }
    let read = || image::ImageReader::open(&unit.photo).ok()?.with_guessed_format().ok()?.decode().ok();
    match picture(ui, egui::Id::unique(("relay_photo", tid.0, slot)), &unit.photo, read) {
        Some(photo) => {
            ui.add(egui::Image::new(&photo).max_size(vec2(WIDTH - 24.0, 260.0)).alt_text(tr("Photo of the unit's settings")));
        }
        None => {
            ui.label(crate::localized_format!("The photo can't be read: {path}", path = unit.photo));
        }
    }
}

/// Typing is one undo step.
fn describe(app: &mut SoundApp, tid: TrackId, slot: usize, mut what: serde_json::Value) {
    (what["track"], what["slot"]) = (json!(tid.0), json!(slot));
    if let Err(e) = app.engine.execute_merged("mix.relay_describe", &what, "relay_describe") {
        app.ui.say(crate::localization::error_text(&e.to_string()));
    }
}
