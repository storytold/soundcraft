use super::modifiers::{ALL_TRACKS, COUNT_UP, SELECTED_TRACKS};
use super::plugin_menu::{MenuSearch, Reach, styled_menu_row, track_reach};
use super::{Route, SoundApp, Track, TrackId, TrackKind, Ui, json};
use soundcraft_model::{BusId, Session};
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
        let text = if *open { name.clone() } else { crate::localized_format!("{name} (unavailable)", name = name) };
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

/// The MIDI output selector of a MIDI or instrument track, as the Edit window draws it, or the output selector of a Mix
/// strip, which has the MIDI output in it.
pub(crate) struct MidiOutputSelector {
    /// "UM-ONE ch 1", with "(unavailable)" when that port is missing, or "No MIDI output".
    pub text: String,
    /// The chosen port is unavailable: the selector takes the warning colour the Playback Engine
    /// window gives a MIDI device that could not be opened, so it shows without opening the menu.
    pub missing: bool,
    /// The full text on hover, for a strip too narrow to show it: "MIDI output: Gone ch 3
    /// (unavailable)".
    pub tooltip: String,
}

pub(crate) fn midi_output_selector(app: &SoundApp, track: &Track) -> MidiOutputSelector {
    let out = soundcraft_model::MidiOutput::of(&app.engine.session().edit, track.id);
    let missing = out.is_some_and(|out| app.midi_output_missing(out.device) == Some(true));
    let text = match out {
        None => crate::localization::text("No MIDI output").to_string(),
        Some(out) if missing => crate::localized_format!("{name} (unavailable)", name = out.label()),
        Some(out) => out.label(),
    };
    let tooltip = if out.is_some() {
        crate::localized_format!("MIDI output: {output}", output = text)
    } else {
        crate::localization::text("MIDI output").to_string()
    };
    MidiOutputSelector { text, missing, tooltip }
}

/// The output selector of a Mix strip: the track's audio output, and after it the port and channel a MIDI or instrument
/// track plays to. A MIDI track with no instrument makes no sound of its own, so it shows only the port.
pub(crate) fn strip_output(app: &SoundApp, track: &Track) -> MidiOutputSelector {
    let audio = route_name(app, &track.mixer.output);
    let plays_out = track.kind.is_midi() && soundcraft_model::MidiOutput::of(&app.engine.session().edit, track.id).is_some();
    if !plays_out {
        return MidiOutputSelector { text: audio, missing: false, tooltip: crate::localization::text("Output").to_string() };
    }
    let midi = midi_output_selector(app, track);
    if track.kind == soundcraft_model::TrackKind::Midi && track.instrument.is_none() {
        return midi;
    }
    let tooltip = format!("{}\n{}", crate::localized_format!("Output: {output}", output = audio), midi.tooltip);
    MidiOutputSelector { text: format!("{audio} + {}", midi.text), missing: midi.missing, tooltip }
}

/// The row of a MIDI or instrument track's output menu that opens its MIDI output menu, with the port and channel now
/// chosen. It stays open for a channel after a port.
fn midi_output_submenu(app: &mut SoundApp, ui: &mut Ui, id: TrackId) {
    let Some(label) = app.engine.session().track(id).filter(|t| t.kind.is_midi()).map(|t| midi_output_selector(app, t).tooltip) else { return };
    let config = egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    let (button, open) = egui::containers::menu::SubMenuButton::new(label).config(config).ui(ui, |ui| midi_output_menu(app, ui, id));
    ui.ctx().accesskit_node_builder(button.id, |node| node.set_expanded(open.is_some()));
    ui.separator();
}

/// The MIDI output menu of a MIDI or instrument track: no output, or one port and one of its 16
/// channels. A channel another track already plays to on that port says "in use".
pub(crate) fn midi_output_menu(app: &mut SoundApp, ui: &mut Ui, id: TrackId) {
    let session = app.engine.session_arc();
    let now = soundcraft_model::MidiOutput::of(&session.edit, id);
    let (device, channel) = (now.map(|o| o.device.to_string()), now.map(|o| o.channel));
    let mut pick: Option<Option<(String, u8)>> = None;
    // The ports are listed while a menu is open; the first list comes on the next frame.
    app.midi_output_menu_open = true;
    let listed = app.midi_output_ports.clone();
    if listed.is_none() {
        ui.ctx().request_repaint();
    }
    let mut ports: Vec<(String, bool)> =
        listed.as_ref().and_then(|l| l.as_ref().ok()).map(|l| l.iter().map(|n| (n.clone(), true)).collect()).unwrap_or_default();
    // A port the track plays to stays in the list while it is unplugged.
    if let Some(d) = &device
        && !ports.iter().any(|(n, _)| n == d)
    {
        ports.push((d.clone(), false));
    }
    ui.strong(crate::localization::text("MIDI output"));
    if ui.selectable_label(device.is_none(), crate::localization::text("No MIDI output")).clicked() {
        pick = Some(None);
    }
    for (name, open) in &ports {
        let text = if *open { name.clone() } else { crate::localized_format!("{name} (unavailable)", name = name) };
        if ui.selectable_label(device.as_deref() == Some(name.as_str()), text).clicked() {
            pick = Some(Some((name.clone(), channel.unwrap_or(0))));
        }
    }
    match &listed {
        Some(Err(why)) => {
            ui.weak(crate::localization::error_text(why));
        }
        Some(Ok(_)) if ports.is_empty() => {
            ui.weak(crate::localization::text("No MIDI output port found"));
        }
        _ => {}
    }
    ui.separator();
    ui.strong(crate::localization::text("Channel"));
    // Channels other tracks already play to on this port.
    let used: Vec<u8> = soundcraft_model::MidiOutput::all(&session.edit)
        .filter(|(t, out)| *t != id && Some(out.device) == device.as_deref() && session.track(*t).is_some_and(|t| t.kind.is_midi()))
        .map(|(_, out)| out.channel)
        .collect();
    ui.add_enabled_ui(device.is_some(), |ui| {
        egui::Grid::new(("midi-output-channel", id.0)).spacing(egui::vec2(2.0, 2.0)).show(ui, |ui| {
            for ch in 0..16u8 {
                let text = if used.contains(&ch) { crate::localized_format!("{n} (in use)", n = ch + 1) } else { format!("{:>2}", ch + 1) };
                if ui.selectable_label(channel == Some(ch), text).clicked()
                    && let Some(d) = &device
                {
                    pick = Some(Some((d.clone(), ch)));
                }
                if ch % 4 == 3 {
                    ui.end_row();
                }
            }
        });
    });
    if let Some(choice) = pick {
        let output = choice.map_or_else(|| "none".to_string(), |(d, ch)| soundcraft_model::MidiOutput { device: &d, channel: ch }.route());
        let _ = app.run("track.midi_output", json!({"track": id.0, "output": output}));
    }
}

/// The MIDI output menu under `resp`.
pub(crate) fn midi_output_popup(app: &mut SoundApp, resp: &egui::Response, id: TrackId) {
    egui::Popup::menu(resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| midi_output_menu(app, ui, id));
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
    let hint = crate::localization::text(if input { "Search inputs…" } else { "Search outputs…" });
    let search = MenuSearch::show(ui, egui::Id::unique(("route-search", id.0, input)), hint);
    let many = many_tracks_hint(input, ui.ctx().os().is_mac());
    let _ = ui.ctx().accesskit_node_builder(search.field_id(), |node| node.set_description(many.as_str()));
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
    if search.typing() {
        // The fixed rows come first. A bus may have the name of a hardware input, so those rows say which they are.
        let fixed_rows = fixed.iter().filter(|(l, _)| search.matches(l)).count();
        let fixed = fixed.iter().map(|(label, value)| (label, value, used_paths.contains(value)));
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
        let picked = search.rows(ui, rows, 420.0, |ui, i, highlighted| match visible.get(i) {
            Some((l, _, used)) => row(ui, highlighted, l, *used),
            None => tracks.get(i - visible.len()).is_some_and(|(_, name)| row(ui, highlighted, &format!("{track_label}: {name}"), false)),
        });
        if let Some((i, (_, value, _))) = picked.and_then(|i| Some((i, visible.get(i)?))) {
            let hardware = input && i < fixed_rows && value.as_str() != "none";
            assign_route(app, ui, id, input, value, hardware);
            ui.close();
        } else if let Some((destination, _)) = picked.and_then(|i| tracks.get(i.checked_sub(visible.len())?)) {
            assign_to_track(app, ui, id, *destination);
            ui.close();
        }
        ui.separator();
        ui.small(egui::RichText::new(many).weak());
        return;
    }
    if !input {
        midi_output_submenu(app, ui, id);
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
        assign_route(app, ui, id, input, value, hardware);
        ui.close();
        return;
    }
    if !input && let Some(destination) = track_submenu(app, ui, id) {
        assign_to_track(app, ui, id, destination);
        ui.close();
    }
    if ui.button(crate::localization::text("new bus...")).clicked() {
        let mut n = busses.len() + 1;
        while app.engine.session().bus_by_name(&format!("Bus {n}")).is_some() || app.engine.session().track_by_name(&format!("Bus {n}")).is_some() {
            n += 1;
        }
        assign_route(app, ui, id, input, &format!("Bus {n}"), false);
        ui.close();
    }
    ui.separator();
    ui.small(egui::RichText::new(many).weak());
}

/// How to route more tracks than the clicked one, as the menu and its search field say it.
fn many_tracks_hint(input: bool, mac: bool) -> String {
    let (selected, all) = (SELECTED_TRACKS.label(mac), ALL_TRACKS.label(mac));
    if input {
        crate::localized_format!(
            "Hold {all} while choosing to set all tracks, {selected} the selected ones.\nAdd {count} to count the inputs up from this track.",
            all = all,
            selected = selected,
            count = COUNT_UP.label(mac)
        )
    } else {
        crate::localized_format!("Hold {all} while choosing to set all tracks, {selected} the selected ones.", all = all, selected = selected)
    }
}

/// The tracks a pick reaches by the keys held, and whether its inputs count up over them.
fn route_reach(m: egui::Modifiers) -> (Reach, bool) {
    if COUNT_UP.with(SELECTED_TRACKS).held(m) {
        (Reach::Selected, true)
    } else if COUNT_UP.with(ALL_TRACKS).held(m) {
        (Reach::All, true)
    } else {
        (track_reach(m), false)
    }
}

/// Sets the clicked track's input or output to `value`, or that of more tracks by the keys held
/// ([`route_reach`]), as one command and so one undo step. After reaching for more tracks the
/// status line says how many were set, which inputs they got when counting up or that this pick
/// has none to count, and how many were left out. `hardware` says the pick is a hardware input: a bus
/// may have the name of one.
fn assign_route(app: &mut SoundApp, ui: &Ui, id: TrackId, input: bool, value: &str, hardware: bool) {
    let (key, cmd) = if input { ("input", "track.input") } else { ("output", "track.output") };
    let (reach, count_up) = route_reach(ui.input(|i| i.modifiers));
    // Only a hardware input has a next one: a bus or "none" goes to every track alike.
    let asked = count_up;
    let count_up = asked && hardware;
    if reach == Reach::One {
        if let Err(e) = app.run(cmd, json!({"track": id.0, key: value, "hardware": hardware})) {
            app.ui.status = crate::localization::error_text(&e);
        }
        return;
    }
    let reached = route_targets(app.engine.session(), id, reach, Pick::of(input, value, hardware), value, count_up);
    let ids: Vec<u64> = reached.tracks.iter().map(|t| t.0).collect();
    let mut params = json!({"tracks": ids, key: value, "hardware": hardware});
    if count_up {
        params["cascade"] = json!(true);
    }
    match app.run(cmd, params) {
        Ok(_) => {
            let ends = if count_up { counted_inputs(app.engine.session(), &reached.tracks) } else { None };
            app.ui.status = route_summary(input, &reached, ends);
            if asked && !count_up {
                app.ui.status = crate::localized_format!("{head}; only hardware inputs count up", head = app.ui.status);
            }
            app.ui.announcement = app.ui.status.clone();
            app.ui.announcements += 1;
        }
        Err(e) => app.ui.status = crate::localization::error_text(&e),
    }
}

/// Routes the clicked track's output into the track `destination` through a bus, or that of more tracks by the keys
/// held, as [`assign_route`] does for a bus.
fn assign_to_track(app: &mut SoundApp, ui: &Ui, id: TrackId, destination: TrackId) {
    let reach = route_reach(ui.input(|i| i.modifiers)).0;
    let reached = track_targets(app.engine.session(), id, reach, destination);
    let ids: Vec<u64> = reached.tracks.iter().map(|t| t.0).collect();
    match app.run("track.route_to_track", json!({"tracks": ids, "destination": destination.0})) {
        Ok(_) if reach == Reach::One => {}
        Ok(_) => {
            app.ui.status = route_summary(false, &reached, None);
            app.ui.announcement = app.ui.status.clone();
            app.ui.announcements += 1;
        }
        Err(e) => app.ui.status = crate::localization::error_text(&e),
    }
}

/// The tracks whose outputs a pick of the track `destination` reaches: those a bus would go to, but for the tracks it
/// already feeds, and itself.
fn track_targets(s: &Session, clicked: TrackId, reach: Reach, destination: TrackId) -> Reached {
    let looped = s.tracks.iter().map(|t| t.id).filter(|t| soundcraft_engine::cmd::route_to_track_refusal(s, *t, destination).is_some());
    targets(s, clicked, reach, Pick::Output, false, &looped.collect())
}

/// What was picked in a route menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pick {
    HardwareInput,
    BusInput,
    NoInput,
    Output,
}

impl Pick {
    /// The pick of `value`; `hardware` as in [`assign_route`].
    fn of(input: bool, value: &str, hardware: bool) -> Self {
        match (input, hardware) {
            (false, _) => Self::Output,
            (true, true) => Self::HardwareInput,
            (true, false) if value.eq_ignore_ascii_case("none") => Self::NoInput,
            (true, false) => Self::BusInput,
        }
    }
}

/// The inputs the first and last of `tracks` have, when there are two or more.
fn counted_inputs(s: &Session, tracks: &[TrackId]) -> Option<(String, String)> {
    let name = |id: &TrackId| match &s.track(*id)?.mixer.input {
        Route::Hardware(name) => Some(name.clone()),
        _ => None,
    };
    match tracks {
        [first, .., last] => Some((name(first)?, name(last)?)),
        _ => None,
    }
}

/// The tracks a pick goes to, and how many it left out.
#[derive(Debug, Default, PartialEq, Eq)]
struct Reached {
    tracks: Vec<TrackId>,
    /// Left out because the bus picked would feed back into them.
    loops: usize,
    /// Selected tracks left out because their kind doesn't play the pick.
    unfit: usize,
    /// Selected tracks above the clicked one, which counting up leaves alone.
    above: usize,
    /// Tracks out of view (hidden, or in a closed folder), which take no number when inputs count up.
    out_of_view: usize,
}

/// The tracks a pick reaches. The clicked track always takes the pick and comes first, as a new bus
/// takes the format of the first track; the others follow in session order:
/// - a hardware input goes to audio tracks and a bus to aux tracks, the kinds that play them;
///   "none" goes to both. An output also goes to instrument tracks, MIDI tracks that play an instrument
///   and routing folders. A folder's input stays: it is the bus its members play into, and another
///   would silence them;
/// - a bus skips the tracks it would feed back into, directly or through other tracks;
/// - inputs counting up go on from the clicked track to the audio tracks below it; those above keep theirs,
///   and so do those out of view, so that the next track in view gets the next input.
fn route_targets(s: &Session, clicked: TrackId, reach: Reach, pick: Pick, value: &str, count_up: bool) -> Reached {
    let bus = s.bus_by_name(value).filter(|_| pick != Pick::HardwareInput);
    let looped = bus.map(|b| tracks_in_loop(s, b.id, pick != Pick::Output)).unwrap_or_default();
    targets(s, clicked, reach, pick, count_up, &looped)
}

/// [`route_targets`], given the tracks the pick would feed back into.
fn targets(s: &Session, clicked: TrackId, reach: Reach, pick: Pick, count_up: bool, looped: &HashSet<TrackId>) -> Reached {
    let input = pick != Pick::Output;
    let mut reached = Reached { tracks: vec![clicked], ..Reached::default() };
    if reach == Reach::One {
        return reached;
    }
    let from = if count_up { s.tracks.iter().position(|t| t.id == clicked).unwrap_or(0) } else { 0 };
    if reach == Reach::Selected {
        reached.above = s.tracks.iter().take(from).filter(|t| s.edit.selected_tracks.contains(&t.id)).count();
    }
    for t in s.tracks.iter().skip(from) {
        if t.id == clicked || (reach != Reach::All && !s.edit.selected_tracks.contains(&t.id)) {
            continue;
        }
        let takes = match t.kind {
            TrackKind::Audio => pick != Pick::BusInput,
            TrackKind::Aux => pick != Pick::HardwareInput,
            TrackKind::Instrument | TrackKind::Folder => !input,
            TrackKind::Midi => !input && t.instrument.is_some(),
            TrackKind::Master | TrackKind::Vca | TrackKind::Video => false,
        };
        if !takes {
            reached.unfit += usize::from(reach == Reach::Selected);
        } else if count_up && !s.track_shown(t) {
            reached.out_of_view += 1;
        } else if looped.contains(&t.id) {
            reached.loops += 1;
        } else {
            reached.tracks.push(t.id);
        }
    }
    reached
}

/// The tracks that would close a loop through `bus`: for an output, those that play what the bus
/// carries, directly or through other aux tracks and folders; for an input, those that feed it.
fn tracks_in_loop(s: &Session, bus: BusId, input: bool) -> HashSet<TrackId> {
    fn writes(t: &Track) -> impl Iterator<Item = BusId> + '_ {
        let sends = t.mixer.sends.iter().flatten().map(|send| &send.target);
        std::iter::once(&t.mixer.output).chain(sends).filter_map(|r| if let Route::Bus(b) = r { Some(*b) } else { None })
    }
    // An audio or instrument track carries no bus on, whatever its input names.
    let reads = |t: &Track| match t.mixer.input {
        Route::Bus(b) if soundcraft_mix::reads_bus(t) => Some(b),
        _ => None,
    };
    let (mut found, mut seen, mut next) = (HashSet::new(), HashSet::from([bus]), vec![bus]);
    while let Some(b) = next.pop() {
        for t in &s.tracks {
            let joined = if input { writes(t).any(|w| w == b) } else { reads(t) == Some(b) };
            if joined && found.insert(t.id) {
                let onward: Vec<BusId> = if input { reads(t).into_iter().collect() } else { writes(t).collect() };
                next.extend(onward.into_iter().filter(|b| seen.insert(*b)));
            }
        }
    }
    found
}

/// "Set the input of 5 tracks: In 1 to In 5; 1 skipped: the bus would feed back into itself".
fn route_summary(input: bool, reached: &Reached, counted: Option<(String, String)>) -> String {
    let mut line = match (input, reached.tracks.len()) {
        (true, 1) => crate::localization::text("Set the input of 1 track").to_string(),
        (true, n) => crate::localized_format!("Set the input of {n} tracks", n = n),
        (false, 1) => crate::localization::text("Set the output of 1 track").to_string(),
        (false, n) => crate::localized_format!("Set the output of {n} tracks", n = n),
    };
    if let Some((first, last)) = counted {
        line = crate::localized_format!("{head}: {first} to {last}", head = line, first = first, last = last);
    }
    let unfit = if input { "these tracks can't play that input" } else { "these tracks have no such output" };
    for (n, why) in [
        (reached.loops, "the bus would feed back into itself"),
        (reached.unfit, unfit),
        (reached.above, "above the clicked track"),
        (reached.out_of_view, "hidden or in a closed folder"),
    ] {
        if n > 0 {
            line = crate::localized_format!("{head}; {n} skipped: {why}", head = line, n = n, why = crate::localization::text(why));
        }
    }
    line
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

#[cfg(test)]
mod route_target_tests {
    use super::*;
    use egui::Modifiers;

    #[test]
    fn the_shared_keys_pick_the_tracks_and_the_command_key_counts_up() {
        let (alt, shift, cmd) = (Modifiers::ALT, Modifiers::SHIFT, Modifiers::COMMAND);
        assert_eq!(route_reach(alt), (Reach::All, false));
        assert_eq!(route_reach(alt | shift), (Reach::Selected, false));
        assert_eq!(route_reach(cmd | alt), (Reach::All, true));
        assert_eq!(route_reach(cmd | alt | shift), (Reach::Selected, true));
        for m in [Modifiers::NONE, shift, cmd, cmd | shift] {
            assert_eq!(route_reach(m), (Reach::One, false), "{m:?}");
        }
    }

    /// Vox, Gtr and Bass are audio tracks, Verb an aux fed by the bus "Send", Keys an instrument.
    fn app() -> SoundApp {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        for (name, kind) in [("Vox", "audio"), ("Gtr", "audio"), ("Verb", "aux"), ("Keys", "instrument"), ("Bass", "audio")] {
            app.run("track.new", json!({"name": name, "kind": kind, "format": "mono"})).unwrap();
        }
        let verb = app.engine.session().track_by_name("Verb").unwrap().id.0;
        app.run("track.input", json!({"track": verb, "input": "Send"})).unwrap();
        app
    }

    fn reached(app: &SoundApp, clicked: &str, reach: Reach, input: bool, value: &str, count_up: bool) -> (Vec<String>, Reached) {
        let s = app.engine.session();
        let id = s.track_by_name(clicked).unwrap().id;
        let hardware = input && value.starts_with("In ") && s.bus_by_name(value).is_none();
        let reached = route_targets(s, id, reach, Pick::of(input, value, hardware), value, count_up);
        (reached.tracks.iter().map(|t| s.track(*t).unwrap().name.clone()).collect(), reached)
    }

    fn set(app: &mut SoundApp, track: &str, key: &str, value: &str) {
        let id = app.engine.session().track_by_name(track).unwrap().id.0;
        app.run(&format!("track.{key}"), json!({"track": id, key: value})).unwrap();
    }

    fn add(app: &mut SoundApp, name: &str, kind: &str) {
        app.run("track.new", json!({"name": name, "kind": kind, "format": "mono"})).unwrap();
    }

    #[test]
    fn a_pick_for_all_tracks_goes_where_it_can_be_heard() {
        let mut app = app();
        add(&mut app, "Echo", "aux");
        let all = |app: &SoundApp, clicked, input, value| reached(app, clicked, Reach::All, input, value, false).0;
        assert_eq!(all(&app, "Gtr", true, "In 2"), ["Gtr", "Vox", "Bass"], "an aux doesn't play a hardware input");
        assert_eq!(all(&app, "Echo", true, "Other"), ["Echo", "Verb"], "an audio track doesn't play a bus, so it keeps its input");
        assert_eq!(all(&app, "Gtr", true, "none"), ["Gtr", "Vox", "Verb", "Bass", "Echo"]);
        assert_eq!(all(&app, "Gtr", false, "main"), ["Gtr", "Vox", "Verb", "Keys", "Bass", "Echo"]);
        // A bus may be named like a hardware input: the menu's row says which one was picked.
        set(&mut app, "Vox", "output", "Send");
        let bus = app.engine.session().bus_by_name("Send").unwrap().id;
        app.engine.session_mut().busses.iter_mut().find(|b| b.id == bus).unwrap().name = "In 3".into();
        assert_eq!(all(&app, "Echo", true, "In 3"), ["Echo", "Verb"]);
        let id = |app: &SoundApp, name: &str| app.engine.session().track_by_name(name).unwrap().id;
        let (gtr, echo) = (id(&app, "Gtr"), id(&app, "Echo"));
        let pick = |app: &mut SoundApp, clicked: TrackId, modifiers: Modifiers, hardware: bool| {
            let raw = egui::RawInput { events: vec![egui::Event::ModifiersChanged(modifiers)], ..Default::default() };
            let ctx = egui::Context::default();
            crate::framework::install_headless(&ctx);
            ctx.run_ui(raw, |ui| assign_route(app, ui, clicked, true, "In 3", hardware)).textures_delta.clear();
        };
        let input = |app: &SoundApp, name: &str| app.engine.session().track_by_name(name).unwrap().mixer.input.clone();
        let hardware = |name: &str| Route::Hardware(name.to_string());
        pick(&mut app, gtr, Modifiers::ALT, true);
        assert_eq!(["Vox", "Gtr", "Bass"].map(|t| input(&app, t)), ["In 3"; 3].map(hardware));
        assert_eq!(input(&app, "Verb"), Route::Bus(bus), "an aux keeps its bus");
        pick(&mut app, gtr, Modifiers::ALT | Modifiers::COMMAND, true);
        assert_eq!(["Gtr", "Bass"].map(|t| input(&app, t)), ["In 3", "In 4"].map(hardware), "it counts up past the bus of that name");
        pick(&mut app, echo, Modifiers::ALT, false);
        assert_eq!(input(&app, "Echo"), Route::Bus(bus));
        assert_eq!(input(&app, "Gtr"), hardware("In 3"), "an audio track doesn't play a bus");
    }

    #[test]
    fn a_bus_skips_the_tracks_it_would_feed_back_into() {
        let mut app = app();
        // Send -> Verb -> Late -> Echo, the last hop through a send.
        add(&mut app, "Echo", "aux");
        set(&mut app, "Verb", "output", "Late");
        set(&mut app, "Echo", "input", "Late");
        let (names, r) = reached(&app, "Gtr", Reach::All, false, "Send", false);
        assert_eq!((names, r.loops), (["Gtr", "Vox", "Keys", "Bass"].map(String::from).to_vec(), 2), "Verb and Echo play that bus");
        assert_eq!(route_summary(false, &r, None), "Set the output of 4 tracks; 2 skipped: the bus would feed back into itself");
        // The other way round: Verb feeds Late, so it can't also play it.
        let (names, r) = reached(&app, "Echo", Reach::All, true, "Late", false);
        assert_eq!((names, r.loops), (vec!["Echo".to_string()], 1));
        // An audio track plays no bus, so one its input names makes no loop.
        set(&mut app, "Bass", "input", "Send");
        assert!(reached(&app, "Gtr", Reach::All, false, "Send", false).0.contains(&"Bass".to_string()));
        // A send carries the bus on as an output does.
        set(&mut app, "Verb", "output", "main");
        assert_eq!(reached(&app, "Gtr", Reach::All, false, "Send", false).1.loops, 1);
        let verb = app.engine.session().track_by_name("Verb").unwrap().id.0;
        app.run("mix.send", json!({"track": verb, "slot": 0, "bus": "Late"})).unwrap();
        assert_eq!(reached(&app, "Gtr", Reach::All, false, "Send", false).1.loops, 2);
    }

    #[test]
    fn a_midi_track_takes_an_output_once_it_plays_an_instrument() {
        let mut app = app();
        add(&mut app, "Lead", "midi");
        let all = |app: &SoundApp, input, value| reached(app, "Vox", Reach::All, input, value, false).0.contains(&"Lead".to_string());
        assert!(!all(&app, false, "main"), "it makes no sound of its own");
        let lead = app.engine.session().track_by_name("Lead").unwrap().id.0;
        app.run("mix.instrument", json!({"track": lead, "plugin": "subtractive_synth"})).unwrap();
        assert!(all(&app, false, "main"));
        assert!(!all(&app, true, "In 2"), "its input is a MIDI device");
    }

    /// Verb feeds Echo, so Verb can take the tracks and Echo can't be sent back into it.
    #[test]
    fn a_track_picked_as_the_output_takes_every_track_the_keys_reach() {
        let mut app = app();
        add(&mut app, "Echo", "aux");
        set(&mut app, "Verb", "output", "Late");
        set(&mut app, "Echo", "input", "Late");
        let id = |app: &SoundApp, name: &str| app.engine.session().track_by_name(name).unwrap().id;
        let (vox, bass, verb) = (id(&app, "Vox"), id(&app, "Bass"), id(&app, "Verb"));
        let output = |app: &SoundApp, t: TrackId| app.engine.session().track(t).unwrap().mixer.output.clone();
        let pick = |app: &mut SoundApp, modifiers: Modifiers| {
            let raw = egui::RawInput { events: vec![egui::Event::ModifiersChanged(modifiers)], ..Default::default() };
            let ctx = egui::Context::default();
            crate::framework::install_headless(&ctx);
            ctx.run_ui(raw, |ui| assign_to_track(app, ui, vox, verb)).textures_delta.clear();
        };
        app.engine.session_mut().edit.selected_tracks = vec![vox, bass, verb];
        let (main, steps) = (output(&app, bass), app.engine.undo_history().len());
        pick(&mut app, Modifiers::NONE);
        assert_eq!(output(&app, bass), main, "a plain click routes the clicked track alone");
        app.run("edit.undo", json!({})).unwrap();
        pick(&mut app, Modifiers::ALT | Modifiers::SHIFT);
        let bus = app.engine.session().track(verb).unwrap().mixer.input.clone();
        assert_eq!((output(&app, vox), output(&app, bass)), (bus.clone(), bus.clone()));
        assert_ne!(output(&app, id(&app, "Gtr")), bus, "Gtr isn't selected");
        assert_eq!(app.ui.status, "Set the output of 2 tracks; 1 skipped: the bus would feed back into itself");
        assert_eq!(app.engine.undo_history().len(), steps + 1);
        // All tracks: Echo hears Verb, so only one way round.
        assert_eq!(track_targets(app.engine.session(), vox, Reach::All, id(&app, "Echo")).loops, 1);
        assert_eq!(track_targets(app.engine.session(), vox, Reach::All, verb).loops, 2);
    }

    #[test]
    fn inputs_count_up_over_audio_tracks_from_the_clicked_one() {
        let app = app();
        assert_eq!(reached(&app, "Gtr", Reach::All, true, "In 3", true).0, ["Gtr", "Bass"], "Vox keeps its input");
        assert_eq!(
            reached(&app, "Verb", Reach::All, true, "In 3", true).0,
            ["Verb", "Bass"],
            "the clicked track takes the pick, whatever is below it"
        );
    }

    #[test]
    fn the_selected_tracks_include_the_clicked_one_and_say_which_were_left_out() {
        let mut app = app();
        let ids = ["Vox", "Keys"].map(|n| app.engine.session().track_by_name(n).unwrap().id);
        app.engine.session_mut().edit.selected_tracks = ids.to_vec();
        let (names, r) = reached(&app, "Bass", Reach::Selected, true, "In 1", false);
        assert_eq!((names, r.unfit), (["Bass", "Vox"].map(String::from).to_vec(), 1));
        assert_eq!(route_summary(true, &r, None), "Set the input of 2 tracks; 1 skipped: these tracks can't play that input");
        let (names, r) = reached(&app, "Bass", Reach::Selected, true, "In 1", true);
        assert_eq!((names, r.above + r.unfit), (vec!["Bass".to_string()], 2), "both selected tracks are accounted for");
        assert!(route_summary(true, &r, None).contains("skipped: above the clicked track"));
    }
}
