use super::plugin_menu::{MenuSearch, styled_menu_row};
use super::{Route, SoundApp, Track, TrackId, Ui, json};
use std::collections::HashSet;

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

/// The name an output or send selector shows for `r`. A route to an output path this session does
/// not have (a deleted path in an older session, or an imported track's), or to one that does not
/// fit the device, is marked unavailable: it plays nothing.
pub(crate) fn output_name(app: &SoundApp, r: &Route) -> String {
    let name = route_name(app, r);
    let Route::Hardware(path) = r else { return name };
    let channels = output_channels(app);
    let available = app
        .engine
        .session()
        .outputs
        .iter()
        .enumerate()
        .find(|(_, p)| p.name.eq_ignore_ascii_case(path))
        .is_some_and(|(index, p)| index == 0 || channels == 0 || usize::from(p.first_channel) + p.format.channels() <= channels);
    if available { name } else { format!("{name} ({})", crate::localization::text("Unavailable")) }
}

/// The first "Bus N" from the bus count on that no bus, track or output path is called, for New
/// Bus: a route names a bus or an output path, so the two never share a name.
pub(crate) fn free_bus_name(session: &soundcraft_model::Session) -> String {
    let taken = |name: &str| {
        session.busses.iter().any(|bus| bus.name.eq_ignore_ascii_case(name))
            || session.track_by_name(name).is_some()
            || session.outputs.iter().any(|path| path.name.eq_ignore_ascii_case(name))
    };
    (session.busses.len() + 1..).map(|n| format!("Bus {n}")).find(|name| !taken(name)).unwrap_or_else(|| "Bus".into())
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
    let midi = input && app.engine.session().track(id).is_some_and(|t| t.kind.is_midi());
    let popup = egui::Popup::menu(resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    let width_key = popup.get_id().with("input_width");
    let was_open = popup.is_open();
    popup.show(|ui| {
        if midi {
            midi_input_menu(app, ui, id);
            return;
        }
        // Query only when opening the selector, never on each frame of the popup. The output
        // selector lists the output paths, whatever the device's width.
        let channels = if input {
            let cached = was_open.then(|| ui.data(|data| data.get_temp(width_key))).flatten();
            cached.unwrap_or_else(|| {
                let channels = app.available_input_channels();
                ui.data_mut(|data| data.insert_temp(width_key, channels));
                channels
            })
        } else {
            0
        };
        route_menu(app, ui, id, input, channels);
    });
}

/// The output paths a track output or send selector lists, as (label, the name `track.output` or
/// `mix.send` is given): the main path, then the other paths in I/O Setup. Only the paths I/O
/// Setup holds are offered; Default there makes one for every pair of the device.
pub(crate) fn output_path_choices(app: &SoundApp) -> Vec<(String, String)> {
    let session = app.engine.session();
    let main_name = session.outputs.first().map_or_else(|| "Out 1-2".to_string(), |o| o.name.clone());
    let mut choices = vec![(main_name, "main".to_string())];
    choices.extend(session.outputs.iter().skip(1).map(|path| (path.name.clone(), path.name.clone())));
    choices
}

/// The device's output channels as the output and send selectors use them (0 when unknown).
pub(crate) fn output_channels(app: &SoundApp) -> usize {
    app.player.as_ref().map_or(0, |player| usize::from(player.device_channels))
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
            Route::Hardware(h) => paths.extend(s.outputs.iter().find(|o| o.name.eq_ignore_ascii_case(h)).map(|o| o.name.clone())),
            Route::Main | Route::Instrument { .. } | Route::None => {}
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

/// Input or output menu: no route and buses on both, plus the hardware inputs, or the output paths in I/O Setup and
/// the Track submenu. `channels` is the device's input count (0 when unknown). Its search field takes typing at once
/// and finds any of them, not just the buses: the tracks an output can go into show as "Track: name" rows.
fn route_menu(app: &mut SoundApp, ui: &mut Ui, id: TrackId, input: bool, channels: usize) {
    let key = if input { "input" } else { "output" };
    let cmd = if input { "track.input" } else { "track.output" };
    let hint = crate::localization::text(if input { "Search inputs…" } else { "Search outputs…" });
    let search = MenuSearch::show(ui, egui::Id::unique(("route-search", id.0, input)), hint);
    let list_height = (ui.ctx().content_rect().height() - 105.0).clamp(48.0, 420.0);
    let busses: Vec<String> = app.engine.session().busses.iter().map(|b| b.name.clone()).collect();
    // (label, the route the command is given)
    let mut fixed = vec![(crate::localization::text(if input { "no input" } else { "no output" }).to_string(), "none".to_string())];
    let width = app.engine.session().track(id).map_or(1, |track| track.channels().max(1));
    if input {
        let channels = if channels == 0 { soundcraft_engine::no_input::NUMBERED_INPUT_COUNT } else { channels };
        fixed.extend((width..=channels).map(|last| {
            let first = last + 1 - width;
            if width == 1 {
                (crate::localized_format!("In {}", first), format!("In {first}"))
            } else {
                (crate::localized_format!("In {}-{}", first, last), format!("In {first}-{last}"))
            }
        }));
        if let Some(track) = app.engine.session().track(id)
            && let Route::Hardware(name) = &track.mixer.input
            && !fixed.iter().any(|(_, value)| value.eq_ignore_ascii_case(name))
        {
            fixed.push((format!("{name} ({})", crate::localization::text("Unavailable")), name.clone()));
        }
    } else {
        fixed.extend(output_path_choices(app));
    }
    let (used_paths, used_busses) = used_by_others(app.engine.session(), id, input);
    // A row of several inputs is used when another track has any of them.
    let path_used = |value: &str| {
        used_paths.contains(value)
            || input && soundcraft_engine::no_input::numbered_inputs(value, width).any(|i| used_paths.contains(&format!("In {i}")))
    };
    let row = |ui: &mut Ui, highlighted: bool, label: &str, used: bool| path_row(ui, label, used, |ui, text| styled_menu_row(ui, highlighted, text));
    if search.typing() {
        // The fixed rows come first. A bus may have the name of a hardware input, so those rows say which they are.
        let fixed_rows = fixed.iter().filter(|(l, _)| search.matches(l)).count();
        let fixed = fixed.iter().map(|(label, value)| (label, value, path_used(value)));
        let visible: Vec<(&String, &String, bool)> =
            fixed.chain(busses.iter().map(|b| (b, b, used_busses.contains(b)))).filter(|(l, ..)| search.matches(l)).collect();
        // The tracks the output can go into through a bus, found by name like the rest.
        let tracks: Vec<(TrackId, String)> = if input {
            Vec::new()
        } else {
            track_destinations(app.engine.session(), id).into_iter().filter(|(_, name)| search.matches(name)).collect()
        };
        let track_label = crate::localization::text("Track");
        let rows = visible.len() + tracks.len();
        let picked = search.rows(ui, rows, list_height, |ui, i, highlighted| match visible.get(i) {
            Some((l, _, used)) => row(ui, highlighted, l, *used),
            None => tracks.get(i - visible.len()).is_some_and(|(_, name)| row(ui, highlighted, &format!("{track_label}: {name}"), false)),
        });
        if let Some((i, (_, value, _))) = picked.and_then(|i| Some((i, visible.get(i)?))) {
            let hardware = input && i < fixed_rows && value.as_str() != "none";
            let _ = app.run(cmd, json!({"track": id.0, key: value, "hardware": hardware, "create_bus": i >= fixed_rows}));
            ui.close();
        } else if let Some((destination, _)) = picked.and_then(|i| tracks.get(i.checked_sub(visible.len())?)) {
            let _ = app.run("track.route_to_track", json!({"track": id.0, "destination": destination.0}));
            ui.close();
        }
        return;
    }
    let mut picked = None;
    let bus_label = crate::localization::text("Bus");
    let mut bus_picked = false;
    if input {
        // One list for all of it, so the inputs of a wide interface and the buses below them can both be reached.
        egui::ScrollArea::vertical().id_salt("route_paths").max_height(list_height).show(ui, |ui| {
            for (label, value) in &fixed {
                if path_row(ui, label, path_used(value), |ui, text| ui.button(text)) {
                    picked = Some(value);
                }
            }
            ui.separator();
            ui.strong(bus_label);
            for bus in &busses {
                if row(ui, false, bus, used_busses.contains(bus)) {
                    picked = Some(bus);
                    bus_picked = true;
                }
            }
        });
    } else {
        let (no_output, paths) = fixed.split_at(1);
        for (label, value) in no_output {
            if path_row(ui, label, false, |ui, text| ui.button(text)) {
                picked = Some(value);
            }
        }
        let output = ui.menu_button(crate::localization::text("Output"), |ui| {
            egui::ScrollArea::vertical().id_salt("route_paths").max_height(list_height).show(ui, |ui| {
                for (label, value) in paths {
                    if path_row(ui, label, path_used(value), |ui, text| ui.button(text)) {
                        picked = Some(value);
                    }
                }
            });
        });
        ui.ctx().accesskit_node_builder(output.response.id, |node| {
            node.set_expanded(output.inner.is_some());
        });
        ui.separator();
        if !busses.is_empty() {
            let bus = ui.menu_button(bus_label, |ui| {
                if let Some(bus) = search
                    .rows(ui, busses.len(), 420.0, |ui, i, highlighted| {
                        busses.get(i).is_some_and(|b| row(ui, highlighted, b, used_busses.contains(b)))
                    })
                    .and_then(|i| busses.get(i))
                {
                    picked = Some(bus);
                    bus_picked = true;
                }
            });
            ui.ctx().accesskit_node_builder(bus.response.id, |node| {
                node.set_expanded(bus.inner.is_some());
            });
        }
    }
    if let Some(value) = picked {
        // An input row other than "no input" is a hardware input, whatever bus has its name.
        let hardware = input && !bus_picked && value.as_str() != "none";
        let _ = app.run(cmd, json!({"track": id.0, key: value, "hardware": hardware, "create_bus": bus_picked}));
        ui.close();
        return;
    }
    if !input && let Some(destination) = track_submenu(app, ui, id) {
        let _ = app.run("track.route_to_track", json!({"track": id.0, "destination": destination.0}));
        ui.close();
    }
    if ui.button(crate::localization::text("new bus...")).clicked() {
        let name = free_bus_name(app.engine.session());
        let _ = app.run(cmd, json!({"track": id.0, key: name}));
        ui.close();
    }
}

#[cfg(test)]
mod tests {
    use super::{input_name, route_menu};
    use crate::{Services, SoundApp};
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };
    use serde_json::json;

    #[test]
    fn stereo_track_defaults_to_a_stereo_input_pair() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"format": "stereo"})).unwrap();
        let track = &app.engine.session().tracks[0];

        assert_eq!(input_name(&app, track), "In 1-2");
    }

    /// A route to an output path the session does not have (a deleted path in an older session,
    /// or an imported track's) shows as unavailable, as an input route does.
    #[test]
    fn an_output_route_to_a_missing_path_shows_unavailable() {
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("setup.io", &json!({"action": "create_output", "name": "Phones", "first_channel": 2})).unwrap();
        let app = SoundApp::new(engine, None, Services::default());
        assert_eq!(super::output_name(&app, &soundcraft_model::Route::Hardware("Phones".into())), "Phones");
        assert_eq!(super::output_name(&app, &soundcraft_model::Route::Hardware("Gone".into())), "Gone (Unavailable)");
        assert_eq!(super::output_name(&app, &soundcraft_model::Route::Main), "Out 1-2");
    }

    /// The output selector lists the paths I/O Setup holds and no others:
    /// an interface pair with no path is not offered, and once I/O Setup has its path, it is
    /// listed and chosen by its name.
    #[test]
    fn the_output_selector_lists_only_the_output_paths_in_io_setup() {
        let _palette = crate::theme::lock_test_palette();
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({"format": "mono"})).unwrap();
        engine.execute("setup.io", &json!({"action": "create_output", "name": "Cue", "first_channel": 4})).unwrap();
        let id = engine.session().tracks[0].id;
        let app = SoundApp::new(engine, None, Services::default());
        let mut h = Harness::builder().with_size(egui::vec2(360.0, 900.0)).with_max_steps(32).build_ui_state(
            move |ui, app: &mut SoundApp| {
                let button = ui.button("Choose output");
                egui::Popup::menu(&button)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| route_menu(app, ui, id, false, 30));
            },
            app,
        );
        h.run();
        h.get_by_label("Choose output").click();
        h.run();
        h.get_by_label("Output").click();
        h.run();
        for listed in ["Out 1-2", "Cue"] {
            assert!(h.query_by_label(listed).is_some(), "{listed} is listed");
        }
        for missing in ["Out 3-4", "Out 9-10", "Out 29-30"] {
            assert!(h.query_by_label(missing).is_none(), "{missing} has no path and is not listed");
        }
        for (name, first) in [("Out 3-4", 2), ("Out 9-10", 8)] {
            h.state_mut().run("setup.io", json!({"action": "create_output", "name": name, "first_channel": first})).unwrap();
        }
        h.run();
        for listed in ["Out 1-2", "Out 3-4", "Cue", "Out 9-10"] {
            assert!(h.query_by_label(listed).is_some(), "{listed} is listed");
        }
        assert!(h.query_by_label("Out 7-8").is_none(), "a pair with no path is still not listed");
        h.get_by_role(egui::accesskit::Role::TextInput).click();
        h.run();
        h.event(egui::Event::Text("9-10".into()));
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        let session = h.state().engine.session();
        assert_eq!(session.tracks[0].mixer.output, soundcraft_model::Route::Hardware("Out 9-10".into()));
        assert!(session.busses.is_empty());
    }

    /// An input pair another track records any of, and an output path another track plays through, say so.
    #[test]
    fn taken_input_pairs_and_output_paths_say_that_another_track_uses_them() {
        let _palette = crate::theme::lock_test_palette();
        for (input, open, taken, free) in [(true, "In 1-2", "In 2-3", "In 5-6"), (false, "Output", "Cue", "Spare")] {
            let mut engine = soundcraft_engine::Engine::default();
            for name in ["Cue", "Spare"] {
                engine.execute("setup.io", &json!({"action": "create_output", "name": name, "first_channel": 4})).unwrap();
            }
            engine.execute("track.new", &json!({"format": "stereo"})).unwrap();
            engine.execute("track.new", &json!({"format": "mono"})).unwrap();
            let (id, other) = (engine.session().tracks[0].id, engine.session().tracks[1].id);
            engine.execute("track.input", &json!({"track": other.0, "input": "In 3", "hardware": true})).unwrap();
            engine.execute("track.output", &json!({"track": other.0, "output": "cue"})).unwrap();
            let app = SoundApp::new(engine, None, Services::default());
            let mut h = Harness::builder().with_size(egui::vec2(360.0, 900.0)).with_max_steps(32).build_ui_state(
                move |ui, app: &mut SoundApp| {
                    let button = ui.button("Choose path");
                    egui::Popup::menu(&button)
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .show(|ui| route_menu(app, ui, id, input, 8));
                },
                app,
            );
            crate::fonts::install(&h.ctx, false);
            h.run();
            h.get_by_label("Choose path").click();
            h.run();
            if !input {
                h.get_by_label(open).click();
                h.run();
            }
            let described = |label: &str| h.get_by_label(label).accesskit_node().description().is_some();
            assert!(described(taken), "{taken}");
            assert!(!described(free), "{free}");
        }
    }

    #[test]
    fn wide_projects_can_scroll_to_and_assign_high_input_and_output_paths() {
        let _palette = crate::theme::lock_test_palette();
        for ports in [32, 64] {
            let mut engine = soundcraft_engine::Engine::default();
            engine.execute("track.new", &json!({"format": "mono"})).unwrap();
            for index in 0..ports {
                engine
                    .execute(
                        "setup.io",
                        &json!({
                            "action": "create_output", "name": format!("USB {:02}", index + 1), "first_channel": index, "format": "mono",
                        }),
                    )
                    .unwrap();
            }
            let id = engine.session().tracks.first().unwrap().id;
            let app = SoundApp::new(engine, None, Services::default());
            let mut ready = false;
            let mut h = Harness::builder().with_size(egui::vec2(360.0, 290.0)).with_max_steps(32).build_ui_state(
                move |ui, app: &mut SoundApp| {
                    if !ready {
                        crate::fonts::install(ui.ctx(), true);
                        crate::theme::apply(ui.ctx(), false);
                        ready = true;
                    }
                    for (label, input) in [("Choose input", true), ("Choose output", false)] {
                        let button = ui.button(label);
                        egui::Popup::menu(&button)
                            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                            // The named paths end the output list.
                            .show(|ui| route_menu(app, ui, id, input, if input { ports } else { 0 }));
                    }
                },
                app,
            );
            h.run();
            h.get_by_label("Choose input").click();
            h.run();
            h.event(egui::Event::Text("in 3".into()));
            h.run();
            assert!(h.query_by_label("In 4").is_none(), "only the matches are listed");
            h.key_press(egui::Key::Enter);
            h.run();
            assert_eq!(h.state().engine.session().tracks[0].mixer.input, soundcraft_model::Route::Hardware("In 3".into()));

            for (button, first, last, input) in
                [("Choose input", "In 1", format!("In {ports}"), true), ("Choose output", "USB 01", format!("USB {ports}"), false)]
            {
                h.get_by_label(button).click();
                h.run();
                if !input {
                    h.get_by_label("Output").click();
                    h.run();
                }
                assert!(h.query_by_label(&last).is_none_or(|node| node.rect().top() >= 290.0), "{last} is beyond the initial viewport");
                h.hover_at(h.get_by_label(first).rect().center());
                h.run();
                // One wheel event scrolls at most about a window's height, so the wheel turns until
                // the list stops moving: scrolled to its end (a few turns at most).
                for _ in 0..8 {
                    let before = h.query_by_label(&last).map(|node| node.rect().top());
                    h.event(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Line,
                        delta: egui::vec2(0.0, -100.0),
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Wheel,
                        modifiers: egui::Modifiers::NONE,
                    });
                    h.run();
                    if h.query_by_label(&last).map(|node| node.rect().top()) == before {
                        break;
                    }
                }
                h.get_by_label(&last).click();
                h.run();
                let track = h.state().engine.session().track(id).unwrap();
                let actual = if input { &track.mixer.input } else { &track.mixer.output };
                assert_eq!(*actual, super::Route::Hardware(last));
            }
        }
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
