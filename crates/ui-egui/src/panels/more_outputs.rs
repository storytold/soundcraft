//! Further output devices in Setup › Playback Engine, for an interface that the system shows as one
//! device per pair of outputs (WASAPI).
use soundcraft_playback::AudioConfig;
use soundcraft_playback::devices::{AudioSystem, DeviceInfo, listed_as, saved_name, telling_name};
use soundcraft_playback::extra::{self, ExtraOutput, ExtraState, ExtraStatus};

use crate::SoundApp;

/// The hardware outputs of `o`, as the output menus number them.
fn outputs(o: &ExtraOutput) -> String {
    match o.channels {
        0 | 1 => crate::localized_format!("Output {n}", n = usize::from(o.first) + 1),
        _ => crate::localized_format!("Outputs {a}–{b}", a = usize::from(o.first) + 1, b = o.end()),
    }
}

/// The main output device that `draft` chooses.
fn main_device<'a>(draft: &AudioConfig, sys: &'a AudioSystem) -> Option<&'a DeviceInfo> {
    draft.output.as_deref().and_then(|name| listed_as(&sys.outputs, name)).or_else(|| sys.outputs.iter().find(|d| d.is_default))
}

/// The devices of `sys` that play nothing yet in `draft`.
fn free<'a>(draft: &AudioConfig, sys: &'a AudioSystem) -> Vec<&'a DeviceInfo> {
    let main = main_device(draft, sys);
    let used = |d: &DeviceInfo| {
        main.is_some_and(|m| m.id == d.id) || draft.extra_outputs.iter().any(|o| listed_as(&sys.outputs, &o.device).is_some_and(|u| u.id == d.id))
    };
    sys.outputs.iter().filter(|d| d.offered && d.max_channels > 0 && !used(d)).collect()
}

/// `device` with the outputs after all those in use: `main` on the main device, and the further ones.
/// It is kept by the name that means it among `devices`.
fn next(draft: &AudioConfig, main: u16, devices: &[DeviceInfo], device: &DeviceInfo) -> Option<ExtraOutput> {
    let first = draft.extra_outputs.iter().map(ExtraOutput::end).fold(usize::from(main.max(2)), usize::max).next_multiple_of(2);
    let next = ExtraOutput { device: saved_name(devices, device), first: u16::try_from(first).ok()?, channels: device.max_channels };
    (next.end() <= soundcraft_mix::MAX_HARDWARE_CHANNELS && draft.extra_outputs.len() < extra::MAX_EXTRA_OUTPUTS).then_some(next)
}

/// The rows below Output device: a row for each further device, and one to add another.
pub(super) fn choice(app: &SoundApp, ui: &mut egui::Ui, draft: &mut AudioConfig, saved: &AudioConfig, sys: &AudioSystem) {
    if !extra::supported(&sys.name) {
        return;
    }
    let hint = crate::localization::text(
        "For an interface that Windows shows as one device for each pair of outputs. These outputs play a moment after the main ones: \
         right for headphones, not for sending to outboard gear and back.",
    );
    let mut remove = None;
    for (i, o) in draft.extra_outputs.iter().enumerate() {
        let label = ui.label(outputs(o));
        ui.horizontal(|ui| {
            let row = egui::vec2(270.0, ui.spacing().interact_size.y);
            let name = ui.allocate_ui_with_layout(row, egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.set_min_width(row.x);
                ui.add_space(ui.spacing().button_padding.x);
                ui.add(egui::Label::new(&o.device).truncate())
            });
            let name = name.inner;
            name.on_hover_text(hint).labelled_by(label.id);
            let button = crate::widgets::close_button(ui, "Remove");
            if button.clicked() {
                remove = Some(i);
            }
            button.accessible_name(crate::localized_format!("Remove {outputs}: {device}", outputs = outputs(o), device = o.device));
        });
        ui.end_row();
    }
    if let Some(i) = remove {
        draft.extra_outputs.remove(i);
    }
    let free = free(draft, sys);
    if free.is_empty() {
        return;
    }
    // The open device's outputs; those that the system lists for one that is not open yet.
    let same = draft.output == saved.output && draft.system == saved.system;
    let open = app.player().filter(|p| !p.silent && same).map(|p| p.main_device_channels);
    let mix = u16::try_from(soundcraft_mix::main_channels(app.engine.session())).unwrap_or(2);
    let main = open.or_else(|| main_device(draft, sys).map(|d| d.opened_outputs(mix))).unwrap_or(2);
    ui.label(crate::localization::text("More outputs"));
    let combo =
        egui::ComboBox::from_id_salt("pe-more").width(300.0).selected_text(crate::localization::text("Add an output device…")).show_ui(ui, |ui| {
            let mut add = None;
            for d in free {
                if ui.selectable_label(false, format!("{} ({} ch)", telling_name(&sys.outputs, d), d.max_channels)).clicked() {
                    add = next(draft, main, &sys.outputs, d);
                }
            }
            draft.extra_outputs.extend(add);
        });
    combo.response.on_hover_text(hint).accessible_name(crate::localization::text("More outputs"));
    ui.end_row();
}

/// The rows below Output: what each further device is doing.
pub(super) fn state(app: &SoundApp, ui: &mut egui::Ui) {
    let Some(player) = app.player() else { return };
    for ExtraStatus { output, state, .. } in player.extra_outputs() {
        ui.label(outputs(&output));
        let text = match state {
            ExtraState::Opening => "opening",
            ExtraState::Playing => "connected",
            ExtraState::Unavailable => "could not be opened",
            ExtraState::Lost => "stopped",
            ExtraState::Taken => "already used by another output",
            ExtraState::Narrow => "has fewer outputs than when it was added",
            ExtraState::NotAnswering => "not answering",
        };
        let text = crate::localized_format!("{device} · {state}", device = output.device, state = crate::localization::text(text));
        let text = egui::RichText::new(text);
        ui.label(if state.is_trouble() { text.color(ui.visuals().warn_fg_color) } else { text });
        ui.end_row();
    }
}

/// Whether the output devices have the `count` hardware outputs from `first` (counted from 0) on; true without a device.
pub(crate) fn connected(app: &SoundApp, first: usize, count: usize) -> bool {
    app.player.as_ref().is_none_or(|player| player.device_channels == 0 || player.has_outputs(first..first + count))
}

/// Whether the `count` hardware outputs from `first` (counted from 0) are played by devices that
/// have asked for audio, not only by ones still opening; true without a device.
pub(crate) fn confirmed(app: &SoundApp, first: usize, count: usize) -> bool {
    app.player.as_ref().is_none_or(|player| player.device_channels == 0 || player.confirmed_outputs(first..first + count))
}

/// What the status line says when further devices leave outputs silent.
pub(crate) fn trouble(silent: &[ExtraStatus]) -> Option<String> {
    let names: Vec<String> = silent.iter().map(|s| format!("{} (“{}”)", outputs(&s.output), s.output.device)).collect();
    (!names.is_empty()).then(|| crate::localized_format!("No sound on {outputs}. See Setup › Playback Engine.", outputs = names.join(", ")))
}

/// The `extra_outputs` of `ui.audio_device`: null or a list.
pub(super) fn parse(v: &serde_json::Value) -> Result<Vec<ExtraOutput>, String> {
    if v.is_null() {
        return Ok(Vec::new());
    }
    let list: Vec<ExtraOutput> = serde_json::from_value(v.clone()).map_err(|e| format!("`extra_outputs`: {e}"))?;
    let max = soundcraft_mix::MAX_HARDWARE_CHANNELS;
    if list.len() > extra::MAX_EXTRA_OUTPUTS || list.iter().any(|o| o.device.is_empty() || o.channels == 0 || o.end() > max) {
        return Err(format!("`extra_outputs` takes up to {} devices, each with a name and 1 or more channels up to {max}", extra::MAX_EXTRA_OUTPUTS));
    }
    Ok(list)
}
