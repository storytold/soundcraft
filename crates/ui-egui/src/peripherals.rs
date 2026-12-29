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
    [(Tab::Surfaces, "Control Surfaces"), (Tab::Synchronization, "Synchronization"), (Tab::Machine, "Machine Control"), (Tab::Midi, "MIDI Inputs")];

#[derive(Default)]
pub(crate) struct Peripherals {
    open: bool,
    tab: Tab,
}

pub(crate) fn open(app: &mut SoundApp, value: Option<bool>) -> serde_json::Value {
    app.peripherals.open = value.unwrap_or(!app.peripherals.open);
    if app.peripherals.open {
        crate::surface::window::look(app);
        crate::machine::prepare(app);
    }
    serde_json::json!({"value": app.peripherals.open})
}

pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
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
}

fn midi(app: &mut SoundApp, ui: &mut egui::Ui) {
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
}
