//! Setup › Control Surfaces: the units, and the commands of their keys.

use super::{Unit, key};
use crate::SoundApp;
use crate::localization::{error_text, text};
use egui::{Button, RichText};

/// The window's own state.
#[derive(Default)]
pub(crate) struct View {
    pub(super) inputs: Vec<String>,
    pub(super) outputs: Vec<String>,
    /// The next key pressed on a surface is taken for the list, not run.
    learning: bool,
    /// The key a command is chosen for, and the words looked for.
    choosing: Option<u8>,
    filter: String,
    said: Option<String>,
}

impl View {
    /// Looks at the MIDI ports again.
    pub(super) fn look(&mut self) {
        self.inputs = soundcraft_playback::midi::input_ports().unwrap_or_default();
        self.outputs = soundcraft_playback::sync::output_ports().unwrap_or_default();
    }

    pub(super) fn wait_for_key(&mut self) {
        (self.learning, self.choosing) = (true, None);
    }

    #[cfg(test)]
    pub(super) fn chosen(&self) -> Option<u8> {
        self.choosing
    }

    /// Takes key `note` for the list when one is waited for.
    pub(super) fn learn(&mut self, note: u8) -> bool {
        if !std::mem::take(&mut self.learning) {
            return false;
        }
        self.choosing = Some(note);
        self.filter.clear();
        true
    }
}

/// The keys by the names printed on them.
fn key_name(note: u8) -> String {
    let strip = |name: &str| format!("{} {}", text(name), (note & 7) + 1);
    let name = match note {
        0x00..=0x07 => return strip("Record Enable"),
        0x08..=0x0F => return strip("Solo"),
        0x10..=0x17 => return strip("Mute"),
        0x18..=0x1F => return strip("Select"),
        0x20..=0x27 => return strip("Knob"),
        key::F1..=key::F8 => return format!("F{}", note - key::F1 + 1),
        key::PLAY => "Play",
        key::STOP => "Stop",
        key::RECORD => "Record",
        key::REWIND => "Rewind",
        key::FORWARD => "Fast Forward",
        key::CYCLE => "Loop Playback",
        key::CLICK => "Click",
        key::MARKER => "Marker",
        key::SAVE => "Save",
        key::UNDO => "Undo",
        key::SHIFT => "Shift",
        key::FLIP => "Flip",
        key::PAN => "Pan",
        key::SEND => "Send",
        key::PLUGIN => "Plugin",
        key::BANK_LEFT => "Bank Left",
        key::BANK_RIGHT => "Bank Right",
        key::CHANNEL_LEFT => "Channel Left",
        key::CHANNEL_RIGHT => "Channel Right",
        _ => return crate::localized_format!("Key {n}", n = note),
    };
    text(name).to_owned()
}

/// `id`'s name as the menus have it.
fn command_name(id: &str) -> String {
    let found = crate::keymap::commands().find(|c| c.0 == id);
    found.map_or_else(|| id.to_owned(), |(_, label, menu, _)| shown(label, &menu))
}

fn shown(label: &str, menu: &str) -> String {
    // The menu of a window's command has the command's own item at its end.
    let item = |s: &str| s.trim_end_matches('.').to_owned();
    let mut path: Vec<&str> = menu.split(" > ").filter(|m| !m.is_empty()).collect();
    path.pop_if(|last| item(last) == item(label));
    path.into_iter().chain([label]).map(text).collect::<Vec<_>>().join(" › ")
}

pub(crate) fn open(app: &mut SoundApp, value: Option<bool>) -> serde_json::Value {
    app.surface.open = value.unwrap_or(!app.surface.open);
    if app.surface.open {
        app.surface.view.look();
    }
    serde_json::json!({"value": app.surface.open})
}

pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open_now = app.surface.open;
    if !open_now {
        app.surface.view.learning = false;
        return;
    }
    let window = crate::window_style::window(text("Control Surfaces"))
        .id(egui::Id::unique("Control Surfaces"))
        .default_pos(ctx.content_rect().center() - egui::vec2(330.0, 260.0));
    let shown = window.open(&mut open_now).default_width(660.0).show(ctx, |ui| {
        contents(app, ui);
    });
    crate::panels::escape_window(ctx, &shown, &mut open_now);
    app.surface.open = open_now;
}

/// Looks for the ports there are, before the contents are shown.
pub(crate) fn look(app: &mut SoundApp) {
    app.surface.view.look();
}

pub(crate) fn contents(app: &mut SoundApp, ui: &mut egui::Ui) {
    ui.label(text("Faders, knobs and keys that speak Mackie Control (MCU). Put the surface in this mode first."));
    ui.add_space(6.0);
    units(app, ui);
    ui.separator();
    keys(app, ui);
}

fn port(ui: &mut egui::Ui, salt: (&str, usize), name: &str, value: &mut String, ports: &[String]) {
    let now = if value.is_empty() { text("None").to_owned() } else { value.clone() };
    let combo = egui::ComboBox::from_id_salt(salt).width(190.0).selected_text(now).truncate().show_ui(ui, |ui| {
        ui.selectable_value(value, String::new(), text("None"));
        for p in ports {
            ui.selectable_value(value, p.clone(), p);
        }
    });
    combo.response.accessible_name(name);
}

fn units(app: &mut SoundApp, ui: &mut egui::Ui) {
    let (inputs, outputs) = (app.surface.view.inputs.clone(), app.surface.view.outputs.clone());
    let states: Vec<Result<bool, String>> =
        app.surface.links.iter().map(|l| l.trouble.clone().map_or(Ok(l.input.is_some() || l.output.is_some()), Err)).collect();
    let mut remove = None;
    if app.ui.surfaces.units.is_empty() {
        ui.label(text("No surface yet. Detect finds the ones that are plugged in."));
    } else {
        egui::Grid::new("surfaces").num_columns(5).spacing([10.0, 6.0]).show(ui, |ui| {
            for head in ["MIDI input", "MIDI output", "Extender", "Status", ""] {
                ui.label(RichText::new(if head.is_empty() { "" } else { text(head) }).strong());
            }
            ui.end_row();
            for (i, unit) in app.ui.surfaces.units.iter_mut().enumerate() {
                port(ui, ("surface_in", i), &crate::localized_format!("MIDI input of surface {n}", n = i + 1), &mut unit.input, &inputs);
                port(ui, ("surface_out", i), &crate::localized_format!("MIDI output of surface {n}", n = i + 1), &mut unit.output, &outputs);
                let hint = text("Eight strips only, without master fader and transport");
                ui.add(egui::Checkbox::without_text(&mut unit.extender)).on_hover_text(hint).accessible_name(text("Extender"));
                match states.get(i) {
                    Some(Ok(true)) => ui.colored_label(egui::Color32::from_rgb(70, 170, 90), text("Connected")),
                    Some(Err(why)) => ui.colored_label(egui::Color32::from_rgb(200, 80, 60), error_text(why)),
                    _ => ui.label(text("Not connected")),
                };
                if ui.button(text("Remove")).clicked() {
                    remove = Some(i);
                }
                ui.end_row();
            }
        });
    }
    if let Some(i) = remove {
        app.ui.surfaces.units.remove(i);
    }
    ui.horizontal(|ui| {
        if ui.button(text("Detect")).clicked() {
            let count = super::detect(app);
            app.surface.view.said = (count == 0).then(|| text("No other surface found. Add it by hand, and choose its MIDI ports.").to_owned());
        }
        if ui.button(text("Add")).clicked() {
            app.surface.view.look();
            app.ui.surfaces.units.push(Unit { extender: !app.ui.surfaces.units.is_empty(), ..Unit::default() });
        }
        if let Some(said) = &app.surface.view.said {
            ui.label(RichText::new(said).small());
        }
    });
}

fn keys(app: &mut SoundApp, ui: &mut egui::Ui) {
    ui.label(RichText::new(text("Keys")).strong());
    ui.label(text("Any key can run a command of the menus instead of its own."));
    let mut remove = None;
    egui::Grid::new("surface_keys").num_columns(3).spacing([14.0, 4.0]).show(ui, |ui| {
        for (note, id) in &app.ui.surfaces.keys {
            ui.label(key_name(*note));
            if ui.button(command_name(id)).clicked() {
                app.surface.view.choosing = Some(*note);
            }
            if ui.button(text("Remove")).accessible_name(crate::localized_format!("Remove {key}", key = key_name(*note))).clicked() {
                remove = Some(*note);
            }
            ui.end_row();
        }
    });
    if let Some(note) = remove {
        app.ui.surfaces.keys.remove(&note);
    }
    let learning = app.surface.view.learning;
    let label = if learning { text("Press a key on the surface…") } else { text("Learn a Key") };
    if ui.add_enabled(!app.ui.surfaces.units.is_empty(), Button::new(label).selected(learning)).clicked() {
        app.surface.view.wait_for_key();
        app.surface.view.learning = !learning;
    }
    if let Some(note) = app.surface.view.choosing {
        choose(app, ui, note);
    }
}

const MORE: [&str; 7] = ["markers.add", "markers.next", "markers.previous", "mix.clear_solos", "mix.clear_mutes", "view.zoom_in", "view.zoom_out"];

/// The commands to choose from for `note`.
fn choose(app: &mut SoundApp, ui: &mut egui::Ui, note: u8) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let label = ui.label(crate::localized_format!("Command for {key}", key = key_name(note)));
        ui.add(egui::TextEdit::singleline(&mut app.surface.view.filter).hint_text(text("Search")).desired_width(240.0)).labelled_by(label.id);
        if ui.button(text("Cancel")).clicked() {
            app.surface.view.choosing = None;
        }
    });
    let words = app.surface.view.filter.to_lowercase();
    let mut list: Vec<(String, &'static str)> = crate::keymap::commands()
        // Those outside the menus mostly ask for values that a key can't give.
        .filter(|c| !c.2.is_empty() || c.0.starts_with("transport.") && c.0 != "transport.locate" || MORE.contains(&c.0))
        .map(|(id, label, menu, _)| (shown(label, &menu), id))
        .filter(|(name, _)| words.split_whitespace().all(|w| name.to_lowercase().contains(w)))
        .collect();
    list.sort();
    list.dedup();
    egui::ScrollArea::vertical().max_height(190.0).auto_shrink([false, true]).show(ui, |ui| {
        for (name, id) in list {
            if ui.selectable_label(app.ui.surfaces.keys.get(&note).is_some_and(|k| k == id), name).clicked() {
                app.ui.surfaces.keys.insert(note, id.to_owned());
                app.surface.view.choosing = None;
            }
        }
    });
}
