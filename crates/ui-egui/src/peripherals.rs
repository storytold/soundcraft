//! Setup › Peripherals: what is plugged in beside the audio device, each on a tab: control surfaces, the timecode and the
//! beat clock, external recorders, and the MIDI inputs.

use crate::SoundApp;
use crate::localization::text;
use egui::RichText;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Tab {
    #[default]
    Surfaces,
    Synchronization,
    Machine,
    Midi,
}

const TABS: [(Tab, &str); 4] =
    [(Tab::Surfaces, "Control Surfaces"), (Tab::Synchronization, "Synchronization"), (Tab::Machine, "Machine Control"), (Tab::Midi, "MIDI Studio")];

#[derive(Default)]
pub(crate) struct Peripherals {
    open: bool,
    tab: Tab,
    /// The MIDI outputs there are, and when they were looked for.
    outputs: (Vec<String>, f64),
    /// The output that plays a test note, until when.
    test: Option<(soundcraft_playback::sync::MidiOut, f64)>,
    trouble: String,
}

/// How often the outputs are looked for again, in seconds.
const LOOK_AGAIN: f64 = 2.0;
const TEST_NOTE: u8 = 60;
const TEST_SECONDS: f64 = 0.4;

pub(crate) fn open(app: &mut SoundApp, value: Option<bool>) -> serde_json::Value {
    app.peripherals.open = value.unwrap_or(!app.peripherals.open);
    if app.peripherals.open {
        crate::surface::window::look(app);
        crate::machine::prepare(app);
    }
    serde_json::json!({"value": app.peripherals.open})
}

/// Opens the window on `tab`, whatever it shows now.
pub(crate) fn open_on(app: &mut SoundApp, tab: Tab) -> serde_json::Value {
    app.peripherals.tab = tab;
    open(app, Some(true))
}

pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    end_test(app, ctx);
    let mut open_now = app.peripherals.open;
    if !open_now {
        return;
    }
    let window = crate::window_style::window(text("Peripherals"))
        .id(egui::Id::unique("Peripherals"))
        .default_pos(ctx.content_rect().center() - egui::vec2(340.0, 280.0));
    let shown = window.open(&mut open_now).default_width(680.0).show(ctx, |ui| {
        ui.horizontal(|ui| {
            for (tab, name) in TABS {
                ui.selectable_value(&mut app.peripherals.tab, tab, text(name));
            }
        });
        ui.separator();
        match app.peripherals.tab {
            Tab::Surfaces => crate::surface::window::contents(app, ui),
            Tab::Synchronization => synchronization(app, ui),
            Tab::Machine => crate::machine::profile(app, ui),
            Tab::Midi => midi(app, ui),
        }
    });
    crate::panels::escape_window(ctx, &shown, &mut open_now);
    app.peripherals.open = open_now;
}

fn synchronization(app: &mut SoundApp, ui: &mut egui::Ui) {
    ui.label(text("With Online on, playback follows the MIDI timecode that comes in."));
    crate::panels::synchronization(app, ui);
    ui.horizontal(|ui| {
        let label = ui.label(text("Clock offset"));
        let s = app.engine.session();
        let rate = s.sample_rate.as_f64();
        let mut ms = s.edit.value("midi.beat_clock.offset", 0.0) / rate * 1_000.0;
        let field = egui::DragValue::new(&mut ms).range(-500.0..=500.0).max_decimals(1).suffix(" ms");
        let hint = text("Makes up for the delay of the connected device: a positive offset sends the clock earlier");
        if ui.add(field).labelled_by(label.id).on_hover_text(hint).changed() {
            let _ = app.run("setup.midi_beat_clock", serde_json::json!({"offset": (ms / 1_000.0 * rate).round()}));
        }
    });
}

/// Lets the test note go.
fn end_test(app: &mut SoundApp, ctx: &egui::Context) {
    let now = ctx.input(|i| i.time);
    let Some((out, until)) = app.peripherals.test.as_mut() else { return };
    if now < *until {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(*until - now));
        return;
    }
    let _ = out.send(&[0x80, TEST_NOTE, 0]);
    app.peripherals.test = None;
}

fn outputs(app: &mut SoundApp, ui: &mut egui::Ui) {
    let now = ui.input(|i| i.time);
    if app.peripherals.outputs.1 <= now {
        app.peripherals.outputs = (soundcraft_playback::sync::output_ports().unwrap_or_default(), now + LOOK_AGAIN);
    }
    ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(LOOK_AGAIN));
    if app.peripherals.outputs.0.is_empty() {
        ui.label(RichText::new(text("No MIDI output")).weak());
    }
    for name in app.peripherals.outputs.0.clone() {
        ui.horizontal(|ui| {
            let free = app.peripherals.test.is_none();
            let test = ui.add_enabled(free, egui::Button::new(text("Test")));
            if test.on_hover_text(text("Plays a note on this output")).clicked() {
                app.peripherals.trouble.clear();
                let sent = soundcraft_playback::sync::MidiOut::open(&name).and_then(|mut out| out.send(&[0x90, TEST_NOTE, 100]).map(|()| out));
                match sent {
                    Ok(out) => app.peripherals.test = Some((out, now + TEST_SECONDS)),
                    Err(why) => app.peripherals.trouble = format!("{name}: {}", crate::localization::error_text(&why)),
                }
            }
            ui.label(&name);
        });
    }
    if !app.peripherals.trouble.is_empty() {
        ui.colored_label(crate::theme::Tokens::current().meter_red, &app.peripherals.trouble);
    }
}

fn midi(app: &mut SoundApp, ui: &mut egui::Ui) {
    ui.strong(text("Inputs"));
    ui.label(text("The MIDI devices heard on armed tracks. A device plugged in later joins the list."));
    ui.add_space(4.0);
    let ports: Vec<(String, bool, bool)> =
        app.midi_inputs.as_ref().map(|m| m.ports().iter().map(|p| (p.name.clone(), p.enabled, p.open)).collect()).unwrap_or_default();
    if ports.is_empty() {
        ui.label(RichText::new(text("No MIDI input")).weak());
    }
    for (name, mut on, heard) in ports {
        let surface = app.ui.surfaces.units.iter().any(|u| u.input == name);
        ui.horizontal(|ui| {
            if ui.add_enabled(!surface, egui::Checkbox::new(&mut on, name.as_str())).changed() {
                let _ = app.run("setup.midi_input_devices", serde_json::json!({ if on { "enable" } else { "disable" }: [name] }));
            }
            if surface {
                ui.label(RichText::new(text("control surface")).weak());
            } else if on && !heard {
                ui.label(RichText::new(text("in use by another program")).small());
            }
        });
    }
    ui.add_space(8.0);
    ui.strong(text("Outputs"));
    ui.label(text("The devices that the clock, control surfaces and external recorders can use."));
    ui.add_space(4.0);
    outputs(app, ui);
}
