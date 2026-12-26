//! RELAY's plugin window: which outputs of the audio device the track goes out on and which inputs it comes back on, the
//! levels, the round trip and its measurement, and what the unit is, with notes and a photo of its knobs.
//!
//! Every change goes through `mix.insert_params`, `mix.relay_describe` and `mix.relay_measured`, so it undoes and scripts
//! like any edit.

use crate::SoundApp;
use crate::localization::text as tr;
use crate::relay::{Stage, State};
use crate::theme::{Tokens, bold, mono};
use egui::{RichText, Ui, vec2};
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
