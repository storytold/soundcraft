use super::*;
use crate::Services;

fn app(units: usize) -> SoundApp {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.surfaces.units = (0..units).map(|i| Unit { input: format!("In {i}"), output: format!("X-Touch {i}"), extender: i > 0 }).collect();
    step(&mut app, &egui::Context::default());
    app
}

fn does(app: &mut SoundApp, unit: usize, message: &[u8]) {
    app.surface.links[unit].heard.lock().unwrap().push(mcu::read(message).unwrap());
    step(app, &egui::Context::default());
}

fn tap(app: &mut SoundApp, note: u8) {
    does(app, 0, &[0x90, note, 127]);
    does(app, 0, &[0x90, note, 0]);
}

fn track(app: &SoundApp, strip: u8) -> soundcraft_model::Track {
    app.engine.session().track(strip_track(app, 0, strip).unwrap()).unwrap().clone()
}

fn told(app: &mut SoundApp) -> Vec<Vec<u8>> {
    app.surface.links[0].sent.clear();
    show(app);
    std::mem::take(&mut app.surface.links[0].sent)
}

#[test]
fn faders_knobs_and_keys_work_the_mixer() {
    let mut app = app(1);
    does(&mut app, 0, &[0x90, 0x69, 127]);
    does(&mut app, 0, &mcu::fader(1, mcu::way(-10.0)));
    assert!((track(&app, 1).mixer.volume_db + 10.0).abs() < 0.05);
    assert!(app.pointer_down && app.surface.holds_volume(track(&app, 1).id));
    does(&mut app, 0, &mcu::fader(1, mcu::way(-20.0)));
    does(&mut app, 0, &[0x90, 0x69, 0]);
    assert!(!app.surface.holds());
    // The motor's own move, or a late word, does nothing.
    does(&mut app, 0, &mcu::fader(1, 1.0));
    assert!((track(&app, 1).mixer.volume_db + 20.0).abs() < 0.05);

    for (first, on) in [
        (key::MUTE, (|t| t.mixer.mute) as fn(&soundcraft_model::Track) -> bool),
        (key::SOLO, |t| t.mixer.solo),
        (key::RECORD_ARM, |t| t.mixer.record_arm),
    ] {
        let before = on(&track(&app, 0));
        tap(&mut app, first);
        assert_ne!(on(&track(&app, 0)), before, "{first}");
        tap(&mut app, first);
        assert_eq!(on(&track(&app, 0)), before, "{first}");
    }
    tap(&mut app, key::SELECT + 2);
    assert_eq!(app.engine.session().edit.selected_tracks, [track(&app, 2).id]);

    let pan = track(&app, 0).mixer.pan[0];
    does(&mut app, 0, &[0xB0, 0x10, 5]);
    assert!((track(&app, 0).mixer.pan[0] - (pan + 0.1).min(1.0)).abs() < 1e-4);
    let id = master(&app).unwrap();
    does(&mut app, 0, &[0x90, 0x70, 127]);
    does(&mut app, 0, &mcu::fader(mcu::MASTER, mcu::way(-3.0)));
    assert!((app.engine.session().track(id).unwrap().mixer.volume_db + 3.0).abs() < 0.05);
}

#[test]
fn one_ride_is_one_undo_step_also_with_two_faders() {
    let mut app = app(1);
    let before = [track(&app, 0).mixer.volume_db, track(&app, 1).mixer.volume_db];
    does(&mut app, 0, &[0x90, 0x68, 127]);
    does(&mut app, 0, &[0x90, 0x69, 127]);
    for i in 0..6u8 {
        does(&mut app, 0, &mcu::fader(i % 2, 0.3 + f32::from(i) * 0.05));
        app.write_automation();
        assert!(app.surface.holds_volume(track(&app, 0).id) && app.surface.holds_volume(track(&app, 1).id));
    }
    app.engine.execute("edit.undo", &json!({})).unwrap();
    assert_eq!([track(&app, 0).mixer.volume_db, track(&app, 1).mixer.volume_db], before);
}

#[test]
fn a_fader_without_a_touch_sensor_is_let_go_by_itself() {
    let mut app = app(1);
    does(&mut app, 0, &mcu::fader(0, 0.5));
    assert!((track(&app, 0).mixer.volume_db + 10.0).abs() < 0.05 && app.surface.holds());
    app.uptime += 1.0;
    step(&mut app, &egui::Context::default());
    assert!(!app.surface.holds());
}

#[test]
fn banks_go_over_the_tracks_of_all_units() {
    let mut app = app(1);
    app.run("track.new", json!({"count": 4})).unwrap();
    let all = strips(&app);
    assert!(all.len() > 8, "{}", all.len());
    tap(&mut app, key::CHANNEL_RIGHT);
    assert_eq!(strip_track(&app, 0, 0), Some(all[1]));
    tap(&mut app, key::BANK_RIGHT);
    tap(&mut app, key::BANK_RIGHT);
    tap(&mut app, key::BANK_RIGHT);
    assert!(strip_track(&app, 0, 0).is_some(), "it stops at the last track");
    tap(&mut app, key::BANK_LEFT);
    for _ in 0..4 {
        tap(&mut app, key::BANK_LEFT);
    }
    assert_eq!(strip_track(&app, 0, 0), Some(all[0]));
    app.ui.surfaces.units.push(Unit { extender: true, ..Unit::default() });
    step(&mut app, &egui::Context::default());
    assert_eq!(strip_track(&app, 1, 0), Some(all[8]));
}

#[test]
fn the_transport_and_the_selected_tracks_automation_are_on_keys() {
    let mut app = app(1);
    let looped = app.engine.session().edit.loop_playback;
    tap(&mut app, key::CYCLE);
    assert_ne!(app.engine.session().edit.loop_playback, looped);
    tap(&mut app, key::PLAY);
    assert!(!app.engine.transport_requests.is_empty());
    tap(&mut app, key::SELECT);
    tap(&mut app, key::TOUCH);
    assert_eq!(track(&app, 0).mixer.automation_mode, AutomationMode::Touch);
    let sent = told(&mut app);
    assert!(sent.contains(&mcu::lamp(key::TOUCH, true)) && sent.contains(&mcu::lamp(key::READ, false)));
    let marks = app.engine.session().markers.len();
    tap(&mut app, key::MARKER);
    assert_eq!(app.engine.session().markers.len(), marks + 1);
    // A key of the person's own comes first.
    run(&mut app, &json!({"keys": {"94": "options.click"}})).unwrap();
    let click = app.engine.session().edit.click;
    tap(&mut app, key::PLAY);
    assert_ne!(app.engine.session().edit.click, click);
    assert!(run(&mut app, &json!({"keys": {"94": "no.such"}})).is_err());
}

#[test]
fn a_key_is_learned_instead_of_run() {
    let mut app = app(1);
    let requests = app.engine.transport_requests.len();
    app.surface.view.wait_for_key();
    tap(&mut app, key::PLAY);
    assert_eq!((app.surface.view.chosen(), app.engine.transport_requests.len()), (Some(key::PLAY), requests));
    tap(&mut app, key::PLAY);
    assert!(app.engine.transport_requests.len() > requests, "only one is learned");
}

#[test]
fn the_unit_shows_names_levels_and_lamps_once() {
    let mut app = app(1);
    let id = track(&app, 0).id;
    app.run("mix.mute", json!({"tracks": [id.0], "value": true})).unwrap();
    let sent = told(&mut app);
    assert!(sent.contains(&mcu::text(false, 0, false, &short(&track(&app, 0).name))));
    assert!(sent.contains(&mcu::lamp(key::MUTE, true)) && sent.contains(&mcu::lamp(key::STOP, true)));
    assert!(sent.contains(&mcu::fader(0, mcu::way(track(&app, 0).mixer.volume_db))));
    assert!(sent.iter().any(|m| m.get(5) == Some(&0x72)), "the displays have the tracks' colours");
    assert_eq!(told(&mut app), Vec::<Vec<u8>>::new(), "nothing changed");
    app.run("mix.volume", json!({"track": id.0, "db": -30.0})).unwrap();
    assert!(told(&mut app).contains(&mcu::fader(0, 0.25)));
    // In hand, its motor stays still.
    does(&mut app, 0, &[0x90, 0x68, 127]);
    app.run("mix.volume", json!({"track": id.0, "db": -12.0})).unwrap();
    assert!(!told(&mut app).iter().any(|m| m[0] == 0xE0));
    does(&mut app, 0, &[0x90, 0x68, 0]);
    assert!(told(&mut app).contains(&mcu::fader(0, mcu::way(-12.0))));
}

#[test]
fn knobs_turn_sends_and_the_parameters_of_a_plugin() {
    let mut app = app(1);
    tap(&mut app, key::SELECT);
    let id = track(&app, 0).id;
    app.run("mix.insert", json!({"track": id.0, "slot": 0, "plugin": "compressor"})).unwrap();
    tap(&mut app, key::PLUGIN);
    show(&mut app);
    let Some(Target::Param(t, _, info)) = knob_target(&app, 0, 0, false) else { panic!() };
    assert_eq!(t, id);
    let Knobs::Plugin(slot, 0) = app.surface.knobs else { panic!() };
    let value = |app: &SoundApp| app.engine.session().track(id).unwrap().mixer.inserts[slot].as_ref().unwrap().params.get(info.id).copied();
    let before = value(&app).unwrap_or(info.default);
    does(&mut app, 0, &[0xB0, 0x10, 0x43]);
    let after = value(&app).unwrap();
    assert!(after < before || before == info.min, "{before} {after}");
    does(&mut app, 0, &[0x90, key::KNOB, 127]);
    assert_eq!(value(&app), Some(info.default));

    app.run("mix.new_bus", json!({"name": "Echo"})).unwrap();
    let slot = track(&app, 0).mixer.sends.iter().position(Option::is_none).unwrap();
    app.run("mix.send", json!({"track": id.0, "slot": slot, "bus": "Echo"})).unwrap();
    app.surface.knobs = Knobs::Send(slot);
    // Flip puts the sends on the faders.
    tap(&mut app, key::FLIP);
    does(&mut app, 0, &[0x90, 0x68, 127]);
    does(&mut app, 0, &mcu::fader(0, mcu::way(-5.0)));
    assert!((track(&app, 0).mixer.sends[slot].as_ref().unwrap().level_db + 5.0).abs() < 0.05);
}

#[test]
fn surfaces_are_found_by_the_names_of_their_ports() {
    let ports = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
    let inputs = ports(&["Keys", "X-Touch", "MIDIIN2 (X-Touch)", "SSL V-MIDI Port 1", "SSL V-MIDI Port 2", "SSL V-MIDI Port 10", "X-Touch-Ext"]);
    let outputs = ports(&["Synth", "X-Touch", "MIDIOUT2 (X-Touch)", "SSL V-MIDI Port 1", "SSL V-MIDI Port 2", "X-Touch-Ext"]);
    let units = found(&[], &inputs, &outputs);
    let names: Vec<_> = units.iter().map(|u| (u.input.as_str(), u.output.as_str(), u.extender)).collect();
    assert_eq!(names, [("X-Touch", "X-Touch", false), ("SSL V-MIDI Port 1", "SSL V-MIDI Port 1", false), ("X-Touch-Ext", "X-Touch-Ext", true)]);
    assert!(found(&units, &inputs, &outputs).is_empty(), "not twice");
}

#[test]
fn names_fit_a_strip_with_their_number() {
    assert_eq!(["Kick", "Guitare 12", "Lead Vocal", "Vox 1"].map(short), ["Kick", "Guit12", "LeadVo", "Vox 1"]);
}

#[test]
fn a_ride_writes_automation_while_the_finger_is_on_the_fader() {
    let mut app = app(1);
    let id = track(&app, 0).id;
    app.run("mix.automation_mode", json!({"tracks": [id.0], "mode": "touch"})).unwrap();
    let points = |app: &SoundApp| track(app, 0).lane(&soundcraft_model::AutoParam::Volume).map_or(0, |l| l.points.len());
    app.run("transport.play", json!({})).unwrap();
    app.handle_transport(0.1);
    let before = points(&app);
    app.write_automation();
    assert_eq!(points(&app), before, "nobody touches it yet");
    does(&mut app, 0, &[0x90, 0x68, 127]);
    for i in 0..10u8 {
        does(&mut app, 0, &mcu::fader(0, 0.4 + f32::from(i) * 0.03));
        app.handle_transport(0.1);
        app.write_automation();
    }
    let lane = track(&app, 0).lane(&soundcraft_model::AutoParam::Volume).unwrap().clone();
    let ridden = lane.points.iter().filter(|p| (-17.0..=-1.0).contains(&p.value)).count();
    assert!(ridden >= 5, "{:?}", lane.points);
}
