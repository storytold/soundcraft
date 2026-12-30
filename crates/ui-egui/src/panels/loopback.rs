//! Playback Engine and `ui.audio_device` use the same explicit measurement actions.
//! Only a confirmed profile belongs to the local preferences. No recording offset is inferred.
use crate::{SoundApp, localization::text};
use serde::Deserialize;
use serde_json::{Value, json};
use soundcraft_playback::loopback::{Profile, Route, Trial, route};

#[derive(Default)]
pub(crate) struct Panel {
    trial: Option<Trial>,
    pending: Option<Profile>,
    error: Option<&'static str>,
    input: usize,
    output: usize,
    confirmation: Option<Route>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Status { input: Option<usize>, output: Option<usize> },
    Start { route: Route, confirm: bool },
    Cancel {},
    Save {},
}

fn current(app: &SoundApp, input: usize, output: usize) -> Result<Route, &'static str> {
    let player = app.player().ok_or("Open an audio output in the desktop app.")?;
    let recorder = app.recorder.as_ref().ok_or("Open Window › Tuner to keep the chosen input open without monitoring a track.")?;
    route(player, recorder, input, output)
}

fn idle(app: &SoundApp) -> Result<(), &'static str> {
    if app.is_playing()
        || app.engine.transport.recording
        || app.take_tail.is_some()
        || app.player().is_some_and(soundcraft_playback::Player::is_playing)
        || app.engine.session().tracks.iter().any(|t| !t.inactive && (t.mixer.input_monitor || t.mixer.record_arm))
    {
        return Err("Stop playback and recording and turn off track monitoring and record enable.");
    }
    Ok(())
}

fn still_here(app: &SoundApp, pair: &Route) -> bool {
    current(app, pair.input.channel, pair.output.channel).as_ref() == Ok(pair)
}

fn status(app: &SoundApp, input: usize, output: usize) -> Value {
    let actual = current(app, input, output);
    let saved = &app.ui.loopback_profile;
    let matches = saved.as_ref().is_some_and(|p| actual.as_ref() == Ok(&p.route));
    json!({
        "route": actual.as_ref().ok(),
        "unavailable": actual.err().or_else(|| idle(app).err()),
        "measuring": app.loopback.trial.is_some(),
        "measurement": app.loopback.pending,
        "error": app.loopback.error,
        "profile": saved,
        "profile_matches": matches,
        "record_offset": app.ui.record_offset,
    })
}

fn save(app: &mut SoundApp, actual: Option<&Route>) -> Result<(), String> {
    let reading = app.loopback.pending.as_ref().ok_or("Measure a return before saving a profile.")?;
    if actual != Some(&reading.route) {
        return Err("The loopback route changed. Measure again before saving.".into());
    }
    app.ui.loopback_profile = app.loopback.pending.take();
    app.recent_changed = true;
    app.ui.say(text("Loopback profile selected for this computer. Record offset is unchanged.").to_owned());
    Ok(())
}

pub(crate) fn tick(app: &mut SoundApp, ctx: &egui::Context) {
    poll(app);
    if app.loopback.trial.is_some() {
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
    }
}

fn poll(app: &mut SoundApp) {
    let Some(trial) = &app.loopback.trial else { return };
    let done = if !still_here(app, trial.route()) {
        Some(Err("The loopback route changed. Check the devices and measure again."))
    } else if let Err(reason) = idle(app) {
        Some(Err(reason))
    } else {
        app.loopback.trial.as_mut().and_then(Trial::poll)
    };
    if let Some(result) = done {
        app.loopback.trial = None;
        match result {
            Ok(profile) => {
                app.ui.say(reading(&profile));
                app.loopback.pending = Some(profile);
            }
            Err(reason) => {
                app.ui.say(text(reason).to_owned());
                app.loopback.error = Some(reason);
            }
        }
    }
}

pub(super) fn command(app: &mut SoundApp, params: &Value) -> Result<Value, String> {
    let action: Action = serde_json::from_value(params.clone()).map_err(|e| format!("loopback: {e}"))?;
    poll(app);
    let panel = &app.loopback;
    let (input, output) = (panel.input.max(1), panel.output.max(1));
    match action {
        Action::Status { input: i, output: o } => return Ok(status(app, i.unwrap_or(input), o.unwrap_or(output))),
        Action::Start { route: pair, confirm } => {
            if !confirm || app.loopback.trial.is_some() {
                return Err("Confirm one loopback measurement at a time.".into());
            }
            idle(app)?;
            if !still_here(app, &pair) {
                return Err("Check and confirm the current loopback route.".into());
            }
            let trial = Trial::start(app.player().ok_or("No output")?, app.recorder.as_ref().ok_or("No input")?, &pair)?;
            app.loopback = Panel { trial: Some(trial), input: pair.input.channel, output: pair.output.channel, ..Default::default() };
        }
        Action::Cancel {} => {
            app.loopback = Panel { input, output, ..Default::default() };
        }
        Action::Save {} => {
            let actual = current(app, input, output);
            save(app, actual.as_ref().ok())?;
        }
    }
    Ok(status(app, app.loopback.input, app.loopback.output))
}

fn run(app: &mut SoundApp, action: Value) {
    if let Err(reason) = app.run("ui.audio_device", json!({"loopback": action})) {
        app.ui.say(crate::localization::error_text(&reason));
    }
}

fn reading(profile: &Profile) -> String {
    let route = &profile.route;
    crate::localized_format!(
        "Output {} to input {} · {} samples ({:.2} ms) · spread {} samples · weakest signal match {:.0}%",
        route.output.channel,
        route.input.channel,
        profile.samples,
        f64::from(profile.samples) * 1000.0 / f64::from(route.input.rate.max(1)),
        profile.spread,
        profile.correlation * 100.0
    )
}

pub(super) fn show(app: &mut SoundApp, ui: &mut egui::Ui) {
    ui.collapsing(text("Measure loopback latency"), |ui| {
        ui.label(text("Measures a cable round trip. Saving a profile keeps it on this computer and leaves Record offset unchanged."));
        if app.ui.loopback_profile.is_some() || app.loopback.pending.is_some() {
            ui.label(text("Even with a perfect signal match, late audio delivery can shift all three readings together."));
        }
        if let Some(profile) = &app.ui.loopback_profile {
            let pair = current(app, app.loopback.input.max(1), app.loopback.output.max(1));
            ui.strong(text(if pair.as_ref() == Ok(&profile.route) { "Saved for this route" } else { "Saved profile does not match the selected route" }));
            ui.label(reading(profile));
        }
        if app.loopback.trial.is_some() {
            ui.label(text("Measuring three returns…"));
            if ui.button(text("Cancel measurement")).clicked() {
                run(app, json!({"action":"cancel"}));
            }
            return;
        }
        if let Some(reason) = app.loopback.error {
            ui.colored_label(ui.visuals().warn_fg_color, text(reason));
        }
        if let Some(pending) = &app.loopback.pending {
            ui.label(reading(pending));
            let matches = still_here(app, &pending.route);
            if !matches {
                ui.label(text("The devices changed. Discard this reading and measure again."));
            }
            if ui.add_enabled(matches, egui::Button::new(text("Save local profile"))).clicked() {
                run(app, json!({"action":"save"}));
            }
            if ui.button(text("Discard reading")).clicked() {
                run(app, json!({"action":"cancel"}));
            }
            return;
        }
        let inputs = app.recorder.as_ref().map_or(1, |r| r.channels.max(1));
        let outputs = app.player().map_or(1, |p| usize::from(p.main_device_channels).max(1));
        ui.horizontal(|ui| {
            for (label, channel, max) in [
                ("Loopback output", &mut app.loopback.output, outputs),
                ("Loopback input", &mut app.loopback.input, inputs),
            ] {
                *channel = (*channel).clamp(1, max);
                let name = ui.label(text(label));
                ui.add(egui::DragValue::new(channel).range(1..=max)).labelled_by(name.id);
            }
        });
        let ready = current(app, app.loopback.input, app.loopback.output).and_then(|r| idle(app).map(|()| r));
        let pair = match ready {
            Ok(pair) => pair,
            Err(why) => {
                app.loopback.confirmation = None;
                ui.label(text(why));
                return;
            }
        };
        ui.label(crate::localized_format!(
            "Output {} on {} ({}) → input {} on {} ({}) · {} Hz",
            pair.output.channel,
            pair.output.id,
            pair.output.system,
            pair.input.channel,
            pair.input.id,
            pair.input.system,
            pair.input.rate
        ));
        ui.label(text("Connect the chosen line output to the line input with a cable. Disconnect speakers and headphones. Turn off direct monitoring and phantom power."));
        if send_pulses(ui, &mut app.loopback.confirmation, &pair) {
            run(app, json!({"action":"start","route":pair,"confirm":true}));
        }
    });
}

fn send_pulses(ui: &mut egui::Ui, confirmed: &mut Option<Route>, pair: &Route) -> bool {
    if confirmed.as_ref() != Some(pair) {
        *confirmed = None;
    }
    // Keep Confirm in place and focused. A double click or another Enter must
    // never land on Send. Show Send only after this exact route was confirmed.
    let ready = confirmed.is_some();
    if ui.button(text("Confirm cable and channels")).clicked() {
        *confirmed = Some(pair.clone());
    }
    if !ready {
        return false;
    }
    let send = ui.button(text("Send three test pulses at −30 dBFS")).clicked();
    if ui.button(text("Cancel")).clicked() {
        *confirmed = None;
        return false;
    }
    send
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Services, UiState};
    use soundcraft_playback::loopback::Endpoint;

    fn app() -> SoundApp {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.ui.record_offset = 17;
        app.ui.loopback_profile = Some(saved());
        app
    }

    fn saved() -> Profile {
        let endpoint = |id: &str| Endpoint {
            system: "Synthetic".into(),
            id: id.to_owned(),
            rate: 48000,
            channels: 2,
            channel: 1,
            opened: Some(512),
            running: Some(512),
            period: 512,
        };
        Profile {
            route: Route { input: endpoint("test-line-in"), output: endpoint("test-line-out") },
            samples: 1203,
            readings: [1203, 1204, 1202],
            spread: 2,
            correlation: 0.98,
            inverted: false,
        }
    }

    #[test]
    fn query_and_refusals_cannot_open_devices_change_placement_or_replace_the_saved_profile() {
        let mut app = app();
        let before = app.engine.session().to_json().unwrap();
        let status = app.run("ui.audio_device", json!({"loopback":{"action":"status"}})).unwrap();
        assert_eq!(status["measuring"], false);
        assert_eq!(status["profile_matches"], false);
        assert!(status["route"].is_null());
        assert_eq!(status["profile"]["samples"], 1203);
        assert_eq!(status["record_offset"], 17);
        let route = saved().route;
        for p in [
            json!({"loopback":{"action":"start","route": route}}),
            json!({"loopback":{"action":"start","confirm": false, "route": route}}),
            json!({"loopback":{"action":"start","confirm": true, "route": route}}),
            json!({"loopback":{"action":"status"}, "record_offset": -20}),
            json!({"loopback":{"action":"start","confirm": true,"route": route}, "output": "elsewhere"}),
            json!({"loopback":{"action":"save"}}),
            json!({"loopback":{"action":"cancel", "output": 2}}),
        ] {
            assert!(app.run("ui.audio_device", p).is_err());
        }
        // A device disappeared between the last return and Save.
        app.loopback.pending = Some(Profile { samples: 84, ..saved() });
        assert!(app.run("ui.audio_device", json!({"loopback":{"action":"save"}})).is_err());
        app.run("ui.audio_device", json!({"loopback":{"action":"cancel"}})).unwrap();
        assert!(app.player().is_none() && app.recorder.is_none());
        assert_eq!(app.ui.loopback_profile, Some(saved()));
        assert_eq!(app.ui.record_offset, 17);
        assert_eq!(app.engine.session().to_json().unwrap(), before);
        assert!(app.engine.undo_label().is_none());
    }

    #[test]
    fn profile_lives_in_preferences_outside_the_song_and_window_configurations() {
        let mut app = app();
        let ui: UiState = serde_json::from_value(serde_json::to_value(&app.ui).unwrap()).unwrap();
        assert_eq!(ui.loopback_profile, Some(saved()));
        app.run("ui.set", json!({"undo_levels": 7})).unwrap();
        assert_eq!(app.ui.loopback_profile, Some(saved()));
        app.run("window.config_new", json!({})).unwrap();
        let layout = &app.ui.configurations[0].1;
        assert!(layout.get("loopback_profile").is_none());
        let mut foreign = layout.clone();
        foreign["loopback_profile"] = json!(Profile { samples: 77, ..saved() });
        crate::windows::recall_configuration(&mut app, &foreign).unwrap();
        assert!(app.run("ui.set", json!({"loopback_profile": null})).is_err());
        assert_eq!(app.ui.loopback_profile, Some(saved()));
        assert!(!app.engine.session().to_json().unwrap().contains("test-line-in"));
    }

    #[test]
    fn only_the_measured_route_can_replace_a_profile_and_request_a_preferences_write() {
        let mut app = app();
        let before = app.engine.session().to_json().unwrap();
        let mut next = saved();
        next.route.output.channel = 2;
        app.loopback.pending = Some(next.clone());
        let mut resized = next.route.clone();
        resized.input.period /= 2;
        for different in [saved().route, resized] {
            assert!(save(&mut app, Some(&different)).is_err());
            assert_eq!(app.ui.loopback_profile, Some(saved()));
            assert!(!app.take_recent_changed());
        }
        save(&mut app, Some(&next.route)).unwrap();
        assert!(app.take_recent_changed());
        assert_eq!(app.ui.loopback_profile, Some(next));
        assert!(app.loopback.pending.is_none());
        assert_eq!(app.ui.record_offset, 17);
        assert_eq!(app.engine.session().to_json().unwrap(), before);
        assert!(app.engine.undo_label().is_none());
    }

    // Exercise the same controls as Playback Engine, counting requests without opening a device.
    fn cable_controls() -> egui_kittest::Harness<'static, (Option<Route>, usize)> {
        let pair = saved().route;
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(|ctx| {
                crate::framework::install_headless(ctx);
                crate::fonts::install(ctx, false);
            })
            .build_ui_state(
                move |ui, state: &mut (Option<Route>, usize)| {
                    if send_pulses(ui, &mut state.0, &pair) {
                        state.1 += 1;
                    }
                },
                (None, 0),
            );
        h.run_steps(2);
        h
    }

    #[test]
    fn a_double_click_on_confirm_cannot_send_the_pulses() {
        use egui::{Event, Modifiers, PointerButton};
        use egui_kittest::kittest::Queryable;
        let mut h = cable_controls();
        let pos = h.get_by_label("Confirm cable and channels").rect().center();
        h.event(Event::PointerMoved(pos));
        h.step();
        for pressed in [true, false, true, false] {
            h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            h.step();
        }
        assert_eq!(h.state().1, 0);
        h.get_by_label("Send three test pulses at −30 dBFS").click();
        h.run_steps(2);
        assert_eq!(h.state().1, 1);
    }

    #[test]
    fn repeating_enter_on_confirm_cannot_send_the_pulses() {
        use egui::{Key, accesskit::Role};
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut h = cable_controls();
        h.get_by_label("Confirm cable and channels").focus();
        h.run_steps(2);
        for (pressed, repeat) in [(true, false), (true, true), (false, false)] {
            h.event(egui::Event::Key { key: Key::Enter, physical_key: None, pressed, repeat, modifiers: egui::Modifiers::NONE });
            h.step();
        }
        assert_eq!(h.state().1, 0, "held Enter");
        h.key_press(Key::Enter);
        h.run_steps(2);
        assert_eq!(h.state().1, 0, "a second press");
        h.key_press(Key::Tab);
        h.run_steps(2);
        assert!(h.get_by_role_and_label(Role::Button, "Send three test pulses at −30 dBFS").accesskit_node().is_focused());
        h.key_press(Key::Enter);
        h.run_steps(2);
        assert_eq!(h.state().1, 1);
    }

    #[test]
    fn opening_the_measurement_panel_in_a_window_with_no_device_is_passive() {
        use egui_kittest::{Harness, kittest::Queryable};
        let mut h = Harness::builder()
            .with_context_setup(|ctx| {
                crate::framework::install_headless(ctx);
                crate::fonts::install(ctx, false);
            })
            .with_size(egui::vec2(800.0, 500.0))
            .build_ui_state(|ui, app: &mut SoundApp| show(app, ui), app());
        h.run_steps(2);
        h.get_by_label("Measure loopback latency").focus();
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(10);
        h.get_by_label("Open an audio output in the desktop app.");
        assert!(h.state().loopback.trial.is_none());
        assert!(h.state().player().is_none() && h.state().recorder.is_none());
    }
}
