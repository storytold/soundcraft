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

/// The hardware input paths the input menu offers a track of `channels` channels, in the groups
/// `first_input` gives a new track: "In 1"…"In 8" for mono, "In 1-2", "In 3-4", … for stereo.
/// A multichannel track takes a group, not a lone "In N" it would still record `channels` inputs on.
fn hardware_inputs(channels: usize) -> Vec<(String, String)> {
    let n = channels.max(1);
    let mut out = Vec::new();
    let mut first = 1;
    while first + n - 1 <= 8 {
        let last = first + n - 1;
        let (label, value) = if n == 1 {
            (crate::localized_format!("In {}", first), format!("In {first}"))
        } else {
            (crate::localized_format!("In {}-{}", first, last), format!("In {first}-{last}"))
        };
        out.push((label, value));
        first += n;
    }
    out
}

/// Input or output menu: no route and buses on both, plus the main output (outputs) or the
/// track's hardware input groups (inputs). Its search field takes typing at once and finds any of them, not just the buses.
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
        let channels = app.engine.session().track(id).map_or(1, |t| t.channels());
        fixed.extend(hardware_inputs(channels));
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
    use super::*;
    use crate::Services;
    use egui::{Rect, Sense, vec2};
    use egui_kittest::{Harness, kittest::Queryable};

    #[test]
    fn stereo_track_defaults_to_a_stereo_input_pair() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"format": "stereo"})).unwrap();
        let track = &app.engine.session().tracks[0];

        assert_eq!(input_name(&app, track), "In 1-2");
    }

    /// #1240: the input menu offers a track's own channel groups — "In 1-2", "In 3-4", … on a
    /// stereo track — not lone mono paths it would still record two channels on.
    #[test]
    fn hardware_inputs_group_by_the_tracks_channels() {
        let values = |channels| hardware_inputs(channels).into_iter().map(|(_, v)| v).collect::<Vec<_>>();
        assert_eq!(values(1), ["In 1", "In 2", "In 3", "In 4", "In 5", "In 6", "In 7", "In 8"]);
        assert_eq!(values(2), ["In 1-2", "In 3-4", "In 5-6", "In 7-8"]);
        assert_eq!(values(4), ["In 1-4", "In 5-8"]);
        assert_eq!(values(6), ["In 1-6"]);
    }

    /// Picking "In 3-4" on the stereo track's input menu routes it there and the selector
    /// reads "In 3-4"; a mono track's menu still offers the lone paths.
    #[test]
    fn the_input_menu_offers_pairs_on_a_stereo_track() {
        let _palette = crate::theme::lock_test_palette();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let new = |app: &mut SoundApp, name: &str, format: &str| {
            TrackId(app.run("track.new", json!({"name": name, "format": format})).unwrap()["tracks"][0].as_u64().unwrap())
        };
        let (stereo, mono) = (new(&mut app, "Gtr", "stereo"), new(&mut app, "Vox", "mono"));
        let mut ready = false;
        let mut h = Harness::builder().with_size(vec2(600.0, 800.0)).build_ui_state(
            move |ui, (app, stereo, mono): &mut (SoundApp, TrackId, TrackId)| {
                if !ready {
                    crate::fonts::install(ui.ctx(), true);
                    crate::theme::apply(ui.ctx(), false);
                    ready = true;
                    return;
                }
                for (i, tid) in [*stereo, *mono].into_iter().enumerate() {
                    let name = app.engine.session().track(tid).map(|t| t.name.clone()).unwrap_or_default();
                    let r = Rect::from_min_size(ui.max_rect().min + vec2(20.0, 20.0 + i as f32 * 40.0), vec2(120.0, 24.0));
                    let resp = ui.interact(r, ui.scope_id().with(("in", tid.0)), Sense::click());
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Button, true, format!("Input for {name}")));
                    route_popup(app, &resp, tid, true);
                }
            },
            (app, stereo, mono),
        );
        h.run();

        h.get_by_label("Input for Gtr").click();
        h.run();
        h.get_by_label("In 3-4").click();
        h.run();
        let (app, _, _) = h.state();
        let gtr = app.engine.session().track(stereo).unwrap();
        assert_eq!(gtr.mixer.input, Route::Hardware("In 3-4".into()));
        assert_eq!(input_name(app, gtr), "In 3-4");

        h.get_by_label("Input for Vox").click();
        h.run();
        assert!(h.query_by_label("In 3-4").is_none(), "a mono track's menu has no pairs");
        h.get_by_label("In 3").click();
        h.run();
        let (app, _, _) = h.state();
        assert_eq!(app.engine.session().track(mono).unwrap().mixer.input, Route::Hardware("In 3".into()));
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
