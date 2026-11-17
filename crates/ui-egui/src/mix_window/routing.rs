use super::plugin_menu::{MenuSearch, styled_menu_row};
use super::{Route, SoundApp, Track, TrackId, Ui, json};
use std::collections::HashSet;

pub(crate) fn route_name(app: &SoundApp, r: &Route) -> String {
    match r {
        Route::None => crate::localization::text("no output").to_string(),
        Route::Main => app.engine.session().outputs.first().map_or_else(|| crate::localization::text("Out 1-2").to_string(), |o| o.name.clone()),
        Route::Bus(b) => app.engine.session().bus(*b).map_or_else(|| "bus?".into(), |b| b.name.clone()),
        Route::Hardware(h) => h.clone(),
        Route::Instrument { track, bus } => {
            let name = app.engine.session().track(*track).map_or_else(|| "?".into(), |t| t.name.clone());
            let outs = app.player.as_ref().map_or_else(Vec::new, |p| p.instrument_outs());
            let out = outs
                .iter()
                .find(|(t, _)| t == track)
                .and_then(|(_, o)| o.get(usize::from(*bus)))
                .map_or_else(|| format!("Out {}", bus + 1), |o| o.name.clone());
            format!("{name} — {out}")
        }
    }
}

/// The input selector's text on a MIDI or instrument track.
pub(crate) fn midi_input_name(track: &Track) -> String {
    let input = soundcraft_model::MidiInput::of(&track.mixer.input);
    if input.device.is_none() && input.channel.is_none() { crate::localization::text("All MIDI").to_string() } else { input.label() }
}

/// The MIDI input menu of a MIDI or instrument track: a device (or all) and a channel (or all).
pub(crate) fn midi_input_menu(app: &mut SoundApp, ui: &mut Ui, id: TrackId) {
    let Some(route) = app.engine.session().track(id).map(|t| t.mixer.input.clone()) else { return };
    let now = soundcraft_model::MidiInput::of(&route);
    let (device, channel) = (now.device.map(str::to_string), now.channel);
    let mut pick: Option<(Option<String>, Option<u8>)> = None;
    let mut devices: Vec<(String, bool)> =
        app.midi_inputs.as_ref().map(|m| m.ports().iter().filter(|p| p.enabled).map(|p| (p.name.clone(), p.open)).collect()).unwrap_or_default();
    // A device the track listens to stays in the list while it is unplugged.
    if let Some(d) = &device
        && !devices.iter().any(|(n, _)| n == d)
    {
        devices.push((d.clone(), false));
    }
    ui.strong(crate::localization::text("MIDI input"));
    if ui.selectable_label(device.is_none(), crate::localization::text("All devices")).clicked() {
        pick = Some((None, channel));
    }
    for (name, open) in &devices {
        let text = if *open { name.clone() } else { crate::localized_format!("{name} (not connected)", name = name) };
        if ui.selectable_label(device.as_deref() == Some(name.as_str()), text).clicked() {
            pick = Some((Some(name.clone()), channel));
        }
    }
    if devices.is_empty() {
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
        // A bus may have the name of this device and channel; this menu has no bus rows.
        let _ = app.run("track.input", json!({"track": id.0, "input": input, "hardware": true}));
    }
}

pub(crate) fn input_name(app: &SoundApp, track: &Track) -> String {
    if track.kind.is_midi() {
        midi_input_name(track)
    } else if track.mixer.input == Route::None {
        crate::localization::text("no input").to_string()
    } else {
        route_name(app, &track.mixer.input)
    }
}

/// The Track submenu of an output or send menu: the tracks `source` can feed through a bus
/// (`track.route_to_track`). Returns the picked track. With none to offer it is shown disabled,
/// with the reason on hover.
pub(crate) fn track_submenu(app: &SoundApp, ui: &mut Ui, source: TrackId) -> Option<TrackId> {
    let destinations = track_destinations(app.engine.session(), source);
    let label = crate::localization::text("Track");
    if destinations.is_empty() {
        ui.add_enabled(false, egui::Button::new(label)).on_disabled_hover_text(crate::localization::text(
            "No Aux Input or Routing Folder track on a bus or no input that can take this track without a loop",
        ));
        return None;
    }
    let mut picked = None;
    // A long list scrolls, as the bus lists do, rather than run off the screen.
    let track = ui.menu_button(label, |ui| {
        egui::ScrollArea::vertical().id_salt(("track-destinations", source.0)).max_height(420.0).show(ui, |ui| {
            for (d, name) in &destinations {
                if ui.button(name).clicked() {
                    picked = Some(*d);
                    ui.close();
                }
            }
        });
    });
    ui.ctx().accesskit_node_builder(track.response.id, |node| {
        node.set_expanded(track.inner.is_some());
    });
    picked
}

/// The tracks `source` can be routed into through a bus, with their names, in track order.
fn track_destinations(s: &soundcraft_model::Session, source: TrackId) -> Vec<(TrackId, String)> {
    soundcraft_engine::cmd::route_to_track_destinations(s, source).into_iter().filter_map(|d| s.track(d).map(|t| (d, t.name.clone()))).collect()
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

/// What other tracks than `id` have as their input (`input`) or as their output, by the names the commands take: the
/// hardware paths, then the busses. A bus may have the name of a hardware input.
fn used_by_others(s: &soundcraft_model::Session, id: TrackId, input: bool) -> (HashSet<String>, HashSet<String>) {
    let (mut paths, mut busses) = (HashSet::new(), HashSet::new());
    // A MIDI or instrument track's input is a MIDI device and channel. A track with no audio path has the default routes
    // without using them, but the instrument of a MIDI track plays into the track's output.
    let used = |t: &Track| if input { t.kind.is_audio_path() && !t.kind.is_midi() } else { t.kind.is_audio_path() || t.instrument.is_some() };
    for t in s.tracks.iter().filter(|t| t.id != id && used(t)) {
        match if input { &t.mixer.input } else { &t.mixer.output } {
            Route::Bus(b) => busses.extend(s.bus(*b).map(|b| b.name.clone())),
            Route::Hardware(h) if input => {
                paths.extend(soundcraft_engine::no_input::numbered_inputs(h, t.format.channels()).map(|i| format!("In {i}")));
            }
            Route::Main if !input => paths.extend(["main".to_string()]),
            Route::Hardware(h) if s.outputs.first().is_some_and(|o| o.name.eq_ignore_ascii_case(h)) => paths.extend(["main".to_string()]),
            Route::Main | Route::Hardware(_) | Route::Instrument { .. } | Route::None => {}
        }
    }
    (paths, busses)
}

/// A path's row in the input or output menu, drawn by `draw`. One that another track uses is bold, and a screen reader
/// says so.
fn path_row(ui: &mut Ui, label: &str, used: bool, draw: impl FnOnce(&mut Ui, egui::RichText) -> egui::Response) -> bool {
    let text = egui::RichText::new(label);
    let row = draw(ui, if used { text.family(egui::FontFamily::Name("bold".into())) } else { text });
    if used {
        ui.ctx().accesskit_node_builder(row.id, |node| node.set_description(crate::localization::text("Used by another track")));
    }
    row.clicked()
}

/// Input or output menu: no route and buses on both, plus the main output (outputs) or inputs 1-8
/// (inputs), and on outputs the Track submenu. Its search field takes typing at once and finds any of them, not just
/// the buses: the tracks an output can go into show as "Track: name" rows.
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
        fixed.extend((1..=soundcraft_engine::no_input::NUMBERED_INPUT_COUNT).map(|i| (crate::localized_format!("In {}", i), format!("In {i}"))));
    } else {
        fixed.push((main_name, "main".to_string()));
    }
    let (used_paths, used_busses) = used_by_others(app.engine.session(), id, input);
    let row = |ui: &mut Ui, highlighted: bool, label: &str, used: bool| path_row(ui, label, used, |ui, text| styled_menu_row(ui, highlighted, text));
    // Multi-out instruments: each output bus a plugin reports, readable as an input on aux
    // and folder tracks ("Kontakt — Out 2"), like the incumbent's plugin-output routing.
    let inst_rows: Vec<(String, String)> = if input {
        app.player
            .as_ref()
            .map_or_else(Vec::new, |p| p.instrument_outs())
            .iter()
            .flat_map(|(t, outs)| {
                let name = app.engine.session().track(*t).map_or_else(|| "?".to_string(), |tr| tr.name.clone());
                outs.iter().enumerate().map(|(i, o)| (format!("{name} — {}", o.name), format!("inst:{}:{i}", t.0))).collect::<Vec<_>>()
            })
            .collect()
    } else {
        Vec::new()
    };
    if search.typing() {
        // The fixed rows come first. A bus may have the name of a hardware input, so those rows say which they are.
        let fixed_rows = fixed.iter().filter(|(l, _)| search.matches(l)).count();
        let fixed = fixed.iter().map(|(label, value)| (label, value, used_paths.contains(value)));
        let visible: Vec<(&String, &String, bool)> = fixed
            .chain(busses.iter().map(|b| (b, b, used_busses.contains(b))))
            .chain(inst_rows.iter().map(|(l, v)| (l, v, false)))
            .filter(|(l, ..)| search.matches(l))
            .collect();
        // The tracks the output can go into through a bus, found by name like the rest.
        let tracks: Vec<(TrackId, String)> = if input {
            Vec::new()
        } else {
            track_destinations(app.engine.session(), id).into_iter().filter(|(_, name)| search.matches(name)).collect()
        };
        let track_label = crate::localization::text("Track");
        let rows = visible.len() + tracks.len();
        let picked = search.rows(ui, rows, 420.0, |ui, i, highlighted| match visible.get(i) {
            Some((l, _, used)) => row(ui, highlighted, l, *used),
            None => tracks.get(i - visible.len()).is_some_and(|(_, name)| row(ui, highlighted, &format!("{track_label}: {name}"), false)),
        });
        if let Some((i, (_, value, _))) = picked.and_then(|i| Some((i, visible.get(i)?))) {
            let hardware = input && i < fixed_rows && value.as_str() != "none";
            let _ = app.run(cmd, json!({"track": id.0, key: value, "hardware": hardware}));
            ui.close();
        } else if let Some((destination, _)) = picked.and_then(|i| tracks.get(i.checked_sub(visible.len())?)) {
            let _ = app.run("track.route_to_track", json!({"track": id.0, "destination": destination.0}));
            ui.close();
        }
        return;
    }
    let mut picked = None;
    for (label, value) in &fixed {
        if !input && value == "main" {
            let output = ui.menu_button(crate::localization::text("Output"), |ui| {
                if path_row(ui, label, used_paths.contains(value), |ui, text| ui.button(text)) {
                    picked = Some(value);
                }
            });
            ui.ctx().accesskit_node_builder(output.response.id, |node| {
                node.set_expanded(output.inner.is_some());
            });
        } else if path_row(ui, label, used_paths.contains(value), |ui, text| ui.button(text)) {
            picked = Some(value);
        }
    }
    // Only a fixed row can be picked so far: an input one other than "no input" is a hardware input.
    let hardware = input && picked.is_some_and(|v| v.as_str() != "none");
    ui.separator();
    let bus_label = crate::localization::text("Bus");
    let mut bus_rows = |ui: &mut Ui| {
        if let Some(bus) = search
            .rows(ui, busses.len(), 420.0, |ui, i, highlighted| busses.get(i).is_some_and(|b| row(ui, highlighted, b, used_busses.contains(b))))
            .and_then(|i| busses.get(i))
        {
            picked = Some(bus);
        }
    };
    if input {
        ui.strong(bus_label);
        bus_rows(ui);
    } else if !busses.is_empty() {
        let bus = ui.menu_button(bus_label, bus_rows);
        ui.ctx().accesskit_node_builder(bus.response.id, |node| {
            node.set_expanded(bus.inner.is_some());
        });
    }
    if let Some(value) = picked {
        let _ = app.run(cmd, json!({"track": id.0, key: value, "hardware": hardware}));
        ui.close();
        return;
    }
    if !input && let Some(destination) = track_submenu(app, ui, id) {
        let _ = app.run("track.route_to_track", json!({"track": id.0, "destination": destination.0}));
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
    if !inst_rows.is_empty() {
        ui.separator();
        ui.strong(crate::localization::text("Instruments"));
        if let Some(value) = search
            .rows(ui, inst_rows.len(), 420.0, |ui, i, highlighted| inst_rows.get(i).is_some_and(|(l, _)| row(ui, highlighted, l, false)))
            .and_then(|i| inst_rows.get(i))
        {
            let _ = app.run(cmd, json!({"track": id.0, key: value.1}));
            ui.close();
        }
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
