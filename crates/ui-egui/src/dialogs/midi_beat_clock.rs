use crate::midi_sync::{MidiSync, valid_port};
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Debug, Clone)]
pub struct MidiBeatClock {
    pub(super) settings: MidiSync,
    pub(super) outputs: Result<Vec<String>, String>,
}

impl MidiBeatClock {
    pub(super) fn new(settings: &MidiSync) -> Self {
        let mut dialog = Self { settings: settings.clone(), outputs: Ok(Vec::new()) };
        dialog.refresh();
        dialog
    }

    fn refresh(&mut self) {
        self.outputs = soundcraft_playback::midi_sync_output_ids(&self.settings.port_ids).map(|found| {
            let labels = found.keys().cloned().collect();
            self.settings.port_ids.extend(found);
            labels
        });
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, enter: bool, app: &mut crate::SoundApp) -> Option<Value> {
        if let Some(error) = app.player.as_ref().and_then(soundcraft_playback::Player::midi_output_error) {
            ui.label(crate::localization::error_text(&error));
        }
        crate::widgets::checkbox(ui, &mut self.settings.enabled, crate::localization::text("Enable MIDI Beat Clock"));
        if ui.button(crate::localization::text("Refresh devices")).clicked() {
            self.refresh();
        }
        let available = self.outputs.as_ref().map(Vec::as_slice).unwrap_or_default();
        if let Err(error) = &self.outputs {
            ui.label(crate::localization::error_text(error));
        } else if available.is_empty() {
            ui.label(crate::localization::text("No MIDI output devices found"));
        }
        let names: BTreeSet<_> = available.iter().chain(self.settings.ports.keys()).cloned().collect();
        let rate = app.engine.session().sample_rate;
        let sr = rate.as_f64();
        let limit = soundcraft_playback::max_sync_offset_samples(rate);
        let timing = app.player.as_ref().map(soundcraft_playback::Player::midi_sync_status);
        egui::ScrollArea::vertical().max_height(240.).show(ui, |ui| {
            for name in names {
                let mut port = self.settings.ports.get(&name).copied().unwrap_or_default();
                let changed = ui
                    .horizontal(|ui| {
                        let enabled = crate::widgets::checkbox(ui, &mut port.enabled, name.as_str()).changed();
                        ui.label(crate::localization::text("Offset (samples)"));
                        // Each field is named for its port, as its visible label does not say which port it calibrates.
                        let field = ui.add(egui::DragValue::new(&mut port.offset_samples).range(-limit..=limit).clamp_existing_to_range(false));
                        let offset =
                            crate::widgets::named_text_field(field, &crate::localized_format!("Offset (samples) for {port}", port = name)).changed();
                        ui.label(format!("{:.2} ms", port.offset_samples as f64 * 1000. / sr));
                        if port.offset_samples.unsigned_abs() > limit as u64 {
                            ui.label(crate::localized_format!(
                                "Saved value exceeds ±250 ms at this rate; playback uses {effective} samples.",
                                effective = port.offset_samples.clamp(-limit, limit)
                            ));
                        }
                        if let Some(port_timing) = timing.as_ref().and_then(|status| status.ports.get(&name))
                            && let Some(lead_us) = port_timing.device_lead_us
                            && port_timing.advance_limited
                            && port_timing.requested_offset_samples == port.offset_samples
                        {
                            ui.label(crate::localized_format!("Limited by the audio output lead ({lead} ms)", lead = lead_us as f64 / 1000.));
                        }
                        if !available.contains(&name) {
                            ui.label(crate::localization::text("The saved MIDI output is unavailable."));
                        }
                        enabled || offset
                    })
                    .inner;
                if changed {
                    self.settings.ports.insert(name, port);
                }
            }
        });
        if ui.button(crate::localization::text("Copy diagnostics")).clicked()
            && let Ok(status) = app.sync_command("setup.midi_sync_status", &json!({}))
        {
            ui.ctx().copy_text(status.to_string());
        }
        let ready = !self.settings.enabled || self.settings.ports.values().any(|p| p.enabled);
        if !ready {
            ui.label(crate::localization::text("Check at least one MIDI output to turn on MIDI Beat Clock."));
        }
        super::buttons_enabled(ui, "OK", enter, ready).then(|| self.chosen())
    }

    /// The parameters of `setup.midi_beat_clock` for what the dialog shows. A port can have no native ID, as the synth
    /// that comes with Windows: it is known by its name alone, and there is no ID to keep.
    fn chosen(&mut self) -> Value {
        self.settings.port_ids.retain(|label, id| self.settings.ports.contains_key(label) && valid_port(id));
        json!({"enabled": self.settings.enabled, "ports": self.settings.ports, "port_ids": self.settings.port_ids})
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::midi_sync::MidiSyncPort;

    /// OK on a port without a native ID, beside one that has an ID.
    #[test]
    fn a_port_without_a_native_id_can_get_the_clock() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let mut settings = MidiSync { enabled: true, ..MidiSync::default() };
        for (name, id) in [("Built-in Synth", ""), ("UM-ONE", "usb-1")] {
            settings.ports.insert(name.into(), MidiSyncPort { enabled: true, offset_samples: 0 });
            settings.port_ids.insert(name.into(), id.into());
        }
        let mut dialog = MidiBeatClock { settings, outputs: Ok(Vec::new()) };

        let chosen = dialog.chosen();
        app.sync_command("setup.midi_beat_clock", &chosen).unwrap();

        let clock = &app.ui.midi_sync;
        assert!(clock.enabled && clock.ports["Built-in Synth"].enabled && clock.ports["UM-ONE"].enabled);
        assert_eq!(clock.port_ids.get("UM-ONE").map(String::as_str), Some("usb-1"));
    }

    /// Each port's offset field says which port it calibrates, and OK says why it is off.
    #[test]
    fn each_offset_field_is_named_for_its_port_and_a_disabled_ok_says_why() {
        use egui_kittest::kittest::Queryable;
        let app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let settings = MidiSync { enabled: true, ..MidiSync::default() };
        let form = MidiBeatClock { settings, outputs: Ok(vec!["DIN".into(), "DIN (2)".into()]) };
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .build_ui_state(|ui, (form, app): &mut (MidiBeatClock, crate::SoundApp)| drop(form.show(ui, false, app)), (form, app));
        h.run();
        for port in ["DIN", "DIN (2)"] {
            assert!(h.query_by_label(&format!("Offset (samples) for {port}")).is_some(), "offset field of {port}");
        }
        assert!(h.query_by_label("Check at least one MIDI output to turn on MIDI Beat Clock.").is_some());
        h.state_mut().0.settings.ports.insert("DIN".into(), MidiSyncPort { enabled: true, offset_samples: 0 });
        h.run();
        assert!(h.query_by_label("Check at least one MIDI output to turn on MIDI Beat Clock.").is_none());
    }
}
