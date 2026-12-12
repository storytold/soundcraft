use super::plugin_menu::{MenuSearch, menu_row};
use super::{Route, SoundApp, Track, TrackId, Ui, json};

pub(crate) fn route_name(app: &SoundApp, r: &Route) -> String {
    match r {
        Route::None => crate::localization::text("no output").to_string(),
        Route::Main => app.engine.session().outputs.first().map_or_else(|| crate::localization::text("Out 1-2").to_string(), |o| o.name.clone()),
        Route::Bus(b) => app.engine.session().bus(*b).map_or_else(|| "bus?".into(), |b| b.name.clone()),
        Route::Hardware(h) => h.clone(),
        // Input-side only: a multi-out instrument's auxiliary bus picked as a track input
        // (craft-libs scraft-format). Named by its track and output number.
        Route::Instrument { track, bus } => {
            let name = app.engine.session().track(*track).map_or_else(|| "?".into(), |t| t.name.clone());
            format!("{name} — Out {}", u16::from(*bus) + 1)
        }
    }
}

/// The input selector's text on a MIDI or instrument track.
pub(crate) fn midi_input_name(app: &SoundApp, track: &Track) -> String {
    let input = soundcraft_model::MidiInput::of(&track.mixer.input);
    match (input.device, input.channel) {
        (None, None) => crate::localization::text("All MIDI").to_string(),
        (Some(d), None) => midi_device_label(app, d),
        (Some(d), Some(c)) => format!("{} ch {}", midi_device_label(app, d), c + 1),
        (None, Some(_)) => input.label(),
    }
}

/// How the MIDI input menu and selector show `device`: its name, or for the MIDI Keyboard
/// window's id the window's name ("MIDI Keyboard window" while a device of that name is listed).
fn midi_device_label(app: &SoundApp, device: &str) -> String {
    if device != crate::panels::windows::KEYBOARD_PORT {
        return device.to_string();
    }
    let name = crate::localization::text("MIDI Keyboard");
    let taken = app.midi_inputs.as_ref().is_some_and(|m| m.ports().iter().any(|p| p.name == name || p.name == "MIDI Keyboard"));
    if taken { crate::localization::text("MIDI Keyboard window") } else { name }.to_string()
}

/// The devices the MIDI input menu offers, each with whether it is connected: the enabled
/// devices, the MIDI Keyboard window (connected while it is open, #1752), and `current`, the
/// device the track listens to, which stays in the list while it is unplugged.
fn midi_input_devices(app: &SoundApp, current: Option<&str>) -> Vec<(String, bool)> {
    let Some(m) = &app.midi_inputs else {
        return current.map(|d| vec![(d.to_string(), false)]).unwrap_or_default();
    };
    let mut devices: Vec<(String, bool)> = m.ports().iter().filter(|p| p.enabled).map(|p| (p.name.clone(), p.open)).collect();
    let keyboard = crate::panels::windows::KEYBOARD_PORT;
    if !devices.iter().any(|(n, _)| n == keyboard) {
        devices.push((keyboard.to_string(), app.ui.show_midi_keyboard));
    }
    if let Some(d) = current
        && !devices.iter().any(|(n, _)| n == d)
    {
        devices.push((d.to_string(), false));
    }
    devices
}

/// Whether the MIDI input menu says no device was found: nothing is listed but the MIDI Keyboard
/// window, and the window is closed. While it is open it is a connected device (#1752).
fn no_device_found(devices: &[(String, bool)]) -> bool {
    devices.iter().all(|(n, open)| n == crate::panels::windows::KEYBOARD_PORT && !open)
}

/// The MIDI input menu of a MIDI or instrument track: a device (or all) and a channel (or all).
pub(crate) fn midi_input_menu(app: &mut SoundApp, ui: &mut Ui, id: TrackId) {
    let Some(route) = app.engine.session().track(id).map(|t| t.mixer.input.clone()) else { return };
    let now = soundcraft_model::MidiInput::of(&route);
    let (device, channel) = (now.device.map(str::to_string), now.channel);
    let mut pick: Option<(Option<String>, Option<u8>)> = None;
    let devices = midi_input_devices(app, device.as_deref());
    ui.strong(crate::localization::text("MIDI input"));
    if ui.selectable_label(device.is_none(), crate::localization::text("All devices")).clicked() {
        pick = Some((None, channel));
    }
    for (name, open) in &devices {
        let label = midi_device_label(app, name);
        let text = if *open { label } else { crate::localized_format!("{name} (not connected)", name = label) };
        if ui.selectable_label(device.as_deref() == Some(name.as_str()), text).clicked() {
            pick = Some((Some(name.clone()), channel));
        }
    }
    if no_device_found(&devices) {
        ui.weak(crate::localization::text("No MIDI input device found"));
    }
    ui.separator();
    ui.strong(crate::localization::text("Channel"));
    egui::Grid::new(("midi-channel", id.0)).spacing(egui::vec2(2.0, 2.0)).show(ui, |ui| {
        if ui.selectable_label(channel.is_none(), crate::localization::text("All")).clicked() {
            pick = Some((device.clone(), None));
        }
        ui.end_row();
        for ch in 0..16u8 {
            if ui.selectable_label(channel == Some(ch), format!("{:>2}", ch + 1)).clicked() {
                pick = Some((device.clone(), Some(ch)));
            }
            if ch % 8 == 7 {
                ui.end_row();
            }
        }
    });
    if let Some((device, channel)) = pick {
        let input = match (soundcraft_model::MidiInput { device: device.as_deref(), channel }).route() {
            Route::Hardware(h) => h,
            _ => "none".to_string(),
        };
        let _ = app.run("track.input", json!({"track": id.0, "input": input}));
    }
}

pub(crate) fn input_name(app: &SoundApp, track: &Track) -> String {
    if track.kind.is_midi() {
        midi_input_name(app, track)
    } else if track.mixer.input == Route::None {
        crate::localization::text("no input").to_string()
    } else {
        route_name(app, &track.mixer.input)
    }
}

/// The input or output menu under `resp`. It closes only on a click outside, so its bus search
/// field can be typed in.
pub(crate) fn route_popup(app: &mut SoundApp, resp: &egui::Response, id: TrackId, input: bool) {
    // The input of a MIDI or instrument track is a MIDI device and channel.
    let midi = input && app.engine.session().track(id).is_some_and(|t| t.kind.is_midi());
    egui::Popup::menu(resp)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| if midi { midi_input_menu(app, ui, id) } else { route_menu(app, ui, id, input) });
}

/// Input or output menu: no route and buses on both, plus the main output (outputs) or inputs 1-8
/// (inputs). Its search field takes typing at once and finds any of them, not just the buses.
fn route_menu(app: &mut SoundApp, ui: &mut Ui, id: TrackId, input: bool) {
    let key = if input { "input" } else { "output" };
    let cmd = if input { "track.input" } else { "track.output" };
    let hint = crate::localization::text(if input { "Search inputs…" } else { "Search outputs…" });
    let search = MenuSearch::show(ui, egui::Id::unique(("route-search", id.0, input)), hint);
    let busses: Vec<String> = app.engine.session().busses.iter().map(|b| b.name.clone()).collect();
    let main_name = app.engine.session().outputs.first().map_or_else(|| "Out 1-2".to_string(), |o| o.name.clone());
    // (label, the route the command is given)
    let mut fixed = vec![(crate::localization::text(if input { "no input" } else { "no output" }).to_string(), "none".to_string())];
    if input {
        fixed.extend((1..=8).map(|i| (crate::localized_format!("In {}", i), format!("In {i}"))));
    } else {
        fixed.push((main_name, "main".to_string()));
    }
    if search.typing() {
        let visible: Vec<(&String, &String)> =
            fixed.iter().map(|(l, v)| (l, v)).chain(busses.iter().map(|b| (b, b))).filter(|(l, _)| search.matches(l)).collect();
        let picked = search.rows(ui, visible.len(), 420.0, |ui, i, highlighted| visible.get(i).is_some_and(|(l, _)| menu_row(ui, highlighted, l)));
        if let Some((_, value)) = picked.and_then(|i| visible.get(i)) {
            let _ = app.run(cmd, json!({"track": id.0, key: value}));
            ui.close();
        }
        return;
    }
    for (label, value) in &fixed {
        if ui.button(label).clicked() {
            let _ = app.run(cmd, json!({"track": id.0, key: value}));
            ui.close();
        }
    }
    ui.separator();
    ui.strong(crate::localization::text("Bus"));
    if let Some(bus) = search
        .rows(ui, busses.len(), 420.0, |ui, i, highlighted| busses.get(i).is_some_and(|b| menu_row(ui, highlighted, b)))
        .and_then(|i| busses.get(i))
    {
        let _ = app.run(cmd, json!({"track": id.0, key: bus}));
        ui.close();
    }
    if ui.button(crate::localization::text("new bus...")).clicked() {
        let mut n = busses.len() + 1;
        while busses.contains(&format!("Bus {n}")) || app.engine.session().track_by_name(&format!("Bus {n}")).is_some() {
            n += 1;
        }
        let _ = app.run(cmd, json!({"track": id.0, key: format!("Bus {n}")}));
        ui.close();
    }
}

#[cfg(test)]
mod tests {
    use super::input_name;
    use crate::{Services, SoundApp};
    use serde_json::json;

    #[test]
    fn stereo_track_defaults_to_a_stereo_input_pair() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"format": "stereo"})).unwrap();
        let track = &app.engine.session().tracks[0];

        assert_eq!(input_name(&app, track), "In 1-2");
    }
}

#[cfg(test)]
mod midi_input_tests {
    use super::*;

    #[test]
    fn a_midi_track_names_its_device_and_channel_on_the_input_selector() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let midi = app.run("track.new", json!({"name": "Synth", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
        let audio = app.run("track.new", json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap();
        let shown = |app: &SoundApp, id: u64| input_name(app, app.engine.session().track(TrackId(id)).unwrap());
        assert_eq!(shown(&app, midi), "All MIDI", "a new MIDI track listens to every device and channel");
        for (input, text) in [
            ("MIDI:10:Drum Pad", "Drum Pad ch 10"),
            ("MIDI:*:Keys", "Keys"),
            ("MIDI:2:*", "All ch 2"),
            ("MIDI:99:*", "All MIDI"),
            ("none", "All MIDI"),
        ] {
            app.run("track.input", json!({"tracks": [midi], "input": input})).unwrap();
            assert_eq!(shown(&app, midi), text, "{input}");
        }
        assert_eq!(shown(&app, audio), "In 1", "an audio track still shows its audio input");
    }

    /// The MIDI Keyboard window is a device a track can listen to alone, with no hardware
    /// connected: connected while the window is open (#1752).
    #[test]
    fn the_midi_input_menu_offers_the_midi_keyboard_window() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        assert_eq!(midi_input_devices(&app, None), Vec::new(), "no MIDI system, no keyboard to play through it");
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), Vec::new()));
        let keyboard = crate::panels::windows::KEYBOARD_PORT.to_string();
        assert_eq!(midi_input_devices(&app, None), vec![(keyboard.clone(), false)]);
        app.ui.show_midi_keyboard = true;
        assert_eq!(midi_input_devices(&app, Some("Keys")), vec![(keyboard.clone(), true), ("Keys".to_string(), false)]);
        assert_eq!(midi_device_label(&app, &keyboard), "MIDI Keyboard", "shown by the window's name");
    }

    /// A device whose port is called exactly "MIDI Keyboard" and the MIDI Keyboard window are two
    /// entries of the MIDI input menu, each with its own state.
    #[test]
    fn a_device_called_midi_keyboard_is_listed_apart_from_the_window() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["MIDI Keyboard".to_string()]));
        let devices = midi_input_devices(&app, None);
        assert_eq!(devices.len(), 2, "{devices:?}");
        assert!(devices.contains(&("MIDI Keyboard".to_string(), true)), "the device, connected: {devices:?}");
        assert!(devices.iter().any(|(n, open)| n != "MIDI Keyboard" && !open), "the window, closed: {devices:?}");
        // The two read differently in the menu and on the selector.
        let shown: Vec<String> = devices.iter().map(|(n, _)| midi_device_label(&app, n)).collect();
        assert_eq!(shown, ["MIDI Keyboard", "MIDI Keyboard window"]);
        let id = app.run("track.new", json!({"name": "Synth", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
        let selector = |app: &mut SoundApp, input: String| {
            app.run("track.input", json!({"tracks": [id], "input": input})).unwrap();
            input_name(app, app.engine.session().track(TrackId(id)).unwrap())
        };
        assert_eq!(selector(&mut app, "MIDI:*:MIDI Keyboard".into()), "MIDI Keyboard", "a saved route to the device stays the device");
        assert_eq!(selector(&mut app, format!("MIDI:2:{}", crate::panels::windows::KEYBOARD_PORT)), "MIDI Keyboard window ch 2");
    }

    /// With no hardware, the open MIDI Keyboard window is listed as connected, so the menu does
    /// not also say that no device was found; with the window closed it does.
    #[test]
    fn the_open_midi_keyboard_window_is_a_device_found() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        assert!(no_device_found(&midi_input_devices(&app, None)), "no MIDI system");
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), Vec::new()));
        assert!(no_device_found(&midi_input_devices(&app, None)), "the window is closed");
        app.ui.show_midi_keyboard = true;
        assert!(!no_device_found(&midi_input_devices(&app, None)), "the open window is listed as connected");
        app.ui.show_midi_keyboard = false;
        assert!(!no_device_found(&midi_input_devices(&app, Some("Keys"))), "an unplugged device the track listens to is listed");
    }
}

#[cfg(test)]
mod no_input_tests {
    use super::input_name;
    use crate::{Services, SoundApp};
    use serde_json::json;

    /// An audio or aux track set to no input says so (it showed "In 1", or "no output" on an aux).
    #[test]
    fn no_input_reads_no_input_on_the_selector() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"format": "mono"})).unwrap();
        app.run("track.new", json!({"kind": "aux"})).unwrap();
        app.run("track.input", json!({"tracks": [app.engine.session().tracks[0].id.0], "input": "none"})).unwrap();
        for track in &app.engine.session().tracks {
            assert_eq!(input_name(&app, track), "no input", "{}", track.name);
        }
    }
}
