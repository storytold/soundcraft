use super::plugin_menu::{MenuSearch, menu_row};
use super::{Route, SoundApp, Track, TrackId, TrackKind, Ui, json};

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
        let _ = app.run("track.input", json!({"track": id.0, "input": input}));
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
    if search.typing() {
        let visible: Vec<(&String, &String)> =
            fixed.iter().map(|(l, v)| (l, v)).chain(busses.iter().map(|b| (b, b))).filter(|(l, _)| search.matches(l)).collect();
        let picked = search.rows(ui, visible.len(), 420.0, |ui, i, highlighted| visible.get(i).is_some_and(|(l, _)| menu_row(ui, highlighted, l)));
        if let Some((_, value)) = picked.and_then(|i| visible.get(i)) {
            assign_route(app, ui, id, input, value);
            ui.close();
        }
        return;
    }
    let mut picked = None;
    for (label, value) in &fixed {
        if !input && value == "main" {
            let output = ui.menu_button(crate::localization::text("Output"), |ui| {
                if ui.button(label).clicked() {
                    picked = Some(value);
                }
            });
            ui.ctx().accesskit_node_builder(output.response.id, |node| {
                node.set_expanded(output.inner.is_some());
            });
        } else if ui.button(label).clicked() {
            picked = Some(value);
        }
    }
    ui.separator();
    let bus_label = crate::localization::text("Bus");
    let mut bus_rows = |ui: &mut Ui| {
        if let Some(bus) = search
            .rows(ui, busses.len(), 420.0, |ui, i, highlighted| busses.get(i).is_some_and(|b| menu_row(ui, highlighted, b)))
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
        assign_route(app, ui, id, input, value);
        ui.close();
        return;
    }
    if ui.button(crate::localization::text("new bus...")).clicked() {
        let mut n = busses.len() + 1;
        while busses.contains(&format!("Bus {n}")) || app.engine.session().track_by_name(&format!("Bus {n}")).is_some() {
            n += 1;
        }
        assign_route(app, ui, id, input, &format!("Bus {n}"));
        ui.close();
    }
    ui.separator();
    let is_mac = ui.ctx().os() == egui::os::OperatingSystem::Mac;
    let name = |m: egui::Modifiers| egui::ModifierNames::NAMES.format(&m, is_mac);
    let (alt, shift, cmd) = (name(egui::Modifiers::ALT), name(egui::Modifiers::SHIFT), name(egui::Modifiers::COMMAND));
    let hint = if input {
        format!("{alt}-click: all tracks · {alt}+{shift}: selected tracks · with {cmd}: cascade the inputs")
    } else {
        format!("{alt}-click: all tracks · {alt}+{shift}: selected tracks")
    };
    ui.small(egui::RichText::new(hint).weak());
}

/// Sets the clicked track's input or output to `value`, or more tracks' by the modifiers held
/// ([`route_targets`]), as one command and so one undo step.
fn assign_route(app: &mut SoundApp, ui: &Ui, id: TrackId, input: bool, value: &str) {
    let key = if input { "input" } else { "output" };
    let cmd = if input { "track.input" } else { "track.output" };
    let mods = ui.input(|i| i.modifiers);
    let (targets, cascade) = {
        let s = app.engine.session();
        let tracks: Vec<(TrackId, bool)> = s.tracks.iter().map(|t| (t.id, takes_route(t.kind, input))).collect();
        let cascadable = input && value.trim().to_ascii_lowercase().starts_with("in ");
        route_targets(&tracks, &s.edit.selected_tracks, id, mods, cascadable)
    };
    let ids: Vec<u64> = targets.iter().map(|t| t.0).collect();
    let _ = app.run(cmd, json!({"tracks": ids, key: value, "cascade": cascade}));
}

/// Whether a track of `kind` has the connection: audio and aux tracks take an input; those and
/// instrument tracks have an output.
fn takes_route(kind: TrackKind, input: bool) -> bool {
    match kind {
        TrackKind::Audio | TrackKind::Aux => true,
        TrackKind::Instrument => !input,
        TrackKind::Master | TrackKind::Midi | TrackKind::Vca | TrackKind::Folder | TrackKind::Video => false,
    }
}

/// Which tracks a routing choice applies to, from the modifiers held on the click, as in Pro
/// Tools: a plain click sets the clicked track; Alt (Option) every track that has the
/// connection; Alt+Shift the selected ones; and with Cmd (Ctrl) held as well a hardware input
/// cascades, the chosen one on the first track and the channels after it on the next ones.
/// `tracks` is the session's order with whether each takes the connection, and the result keeps
/// that order. A widening modifier with nothing to widen to falls back to the clicked track.
pub(crate) fn route_targets(
    tracks: &[(TrackId, bool)],
    selected: &[TrackId],
    clicked: TrackId,
    mods: egui::Modifiers,
    cascadable: bool,
) -> (Vec<TrackId>, bool) {
    if !mods.alt {
        return (vec![clicked], false);
    }
    let pool: Vec<TrackId> = tracks.iter().filter(|(id, takes)| *takes && (!mods.shift || selected.contains(id))).map(|(id, _)| *id).collect();
    let targets = if pool.is_empty() { vec![clicked] } else { pool };
    (targets, cascadable && mods.command)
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
    use super::route_targets;
    use egui::Modifiers;
    use soundcraft_model::TrackId;

    fn t(n: u64) -> TrackId {
        TrackId(n)
    }

    #[test]
    fn a_plain_click_sets_the_clicked_track_only() {
        let tracks = [(t(1), true), (t(2), true), (t(3), false)];
        assert_eq!(route_targets(&tracks, &[t(1), t(2)], t(2), Modifiers::NONE, true), (vec![t(2)], false));
        assert_eq!(route_targets(&tracks, &[t(1)], t(2), Modifiers::COMMAND, true), (vec![t(2)], false), "Cmd alone doesn't widen or cascade");
        assert_eq!(route_targets(&tracks, &[t(1)], t(2), Modifiers::SHIFT, true), (vec![t(2)], false));
    }

    #[test]
    fn alt_takes_every_track_with_the_connection_and_alt_shift_the_selected_ones() {
        let tracks = [(t(1), true), (t(2), true), (t(3), false), (t(4), true)];
        assert_eq!(route_targets(&tracks, &[], t(2), Modifiers::ALT, false), (vec![t(1), t(2), t(4)], false));
        let alt_shift = Modifiers::ALT | Modifiers::SHIFT;
        assert_eq!(
            route_targets(&tracks, &[t(4), t(1), t(3)], t(1), alt_shift, true),
            (vec![t(1), t(4)], false),
            "session order; track 3 can't take it"
        );
        assert_eq!(route_targets(&tracks, &[], t(2), alt_shift, true), (vec![t(2)], false), "nothing selected: the clicked track");
        assert_eq!(route_targets(&[(t(3), false)], &[], t(3), Modifiers::ALT, true), (vec![t(3)], false));
    }

    #[test]
    fn cmd_with_alt_cascades_a_hardware_input_but_never_a_bus() {
        let tracks = [(t(1), true), (t(2), true)];
        let m = Modifiers::ALT | Modifiers::COMMAND;
        assert_eq!(route_targets(&tracks, &[], t(1), m, true), (vec![t(1), t(2)], true));
        assert_eq!(route_targets(&tracks, &[t(2)], t(1), m | Modifiers::SHIFT, true), (vec![t(2)], true), "on the selected tracks");
        assert_eq!(route_targets(&tracks, &[], t(1), m, false), (vec![t(1), t(2)], false), "a bus or \"none\" has nothing to cascade");
    }
}
