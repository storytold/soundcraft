//! The AFL/PFL path row of I/O Setup, the AFL/PFL level window a Solo button opens, and the status
//! line of a Solo Mode change. The mixer side is `soundcraft_mix::listen`.

use crate::SoundApp;
use egui::vec2;
use serde_json::{Value, json};
use soundcraft_mix::{LISTEN_LEVEL_RANGE_DB, ListenMode};

/// The "AFL/PFL Path" row under the output paths: None or any output path, and "Unavailable" when
/// the chosen path does not fit the open device of `channels` outputs (0: none open).
pub(crate) fn afl_pfl_path_row(app: &mut SoundApp, ui: &mut egui::Ui, channels: usize) {
    let s = app.engine.session();
    let current = soundcraft_mix::afl_pfl_path_index(s);
    let paths: Vec<(String, soundcraft_model::ChannelFormat)> =
        s.outputs.iter().enumerate().map(|(i, p)| (p.name.clone(), if i == 0 { s.main_format() } else { p.format })).collect();
    let none = crate::localization::text("None").to_string();
    let shown = |i: usize| paths.get(i).map(|(name, fmt)| format!("{name} ({})", crate::localization::text(fmt.label())));
    let mut choice: Option<Value> = None;
    ui.horizontal(|ui| {
        let label = ui.label(crate::localization::text("AFL/PFL Path"));
        let combo =
            egui::ComboBox::from_id_salt("afl_pfl_path").selected_text(current.and_then(shown).unwrap_or_else(|| none.clone())).show_ui(ui, |ui| {
                if ui.selectable_label(current.is_none(), &none).clicked() && current.is_some() {
                    choice = Some(Value::Null);
                }
                for (i, (name, _)) in paths.iter().enumerate() {
                    if ui.selectable_label(current == Some(i), shown(i).unwrap_or_default()).clicked() && current != Some(i) {
                        choice = Some(json!(name));
                    }
                }
            });
        combo.response.labelled_by(label.id).on_hover_text(crate::localization::text("Where AFL and PFL solos are heard"));
        let unfit = current
            .filter(|&i| i != 0)
            .and_then(|i| app.engine.session().outputs.get(i))
            .is_some_and(|p| channels > 0 && usize::from(p.first_channel) + p.format.channels() > channels);
        if unfit {
            ui.label(crate::localization::text("Unavailable"));
        }
    });
    if let Some(path) = choice {
        let _ = app.run("setup.afl_pfl_path", json!({"path": path}));
    }
}

/// The level window of the solo mode in effect, "AFL Level" or "PFL Level", while it is open: a
/// fader on the same dB taper as the mixer's faders, its value, the listen bus's peak, and a 0 dB
/// button. Esc or a click outside closes it, as with other popups. It closes by itself in SIP.
pub(crate) fn listen_level(app: &mut SoundApp, ctx: &egui::Context) {
    // The press that closed the window is over once nothing is held or let go in this frame.
    if !ctx.input(|i| i.pointer.any_down() || i.pointer.any_released()) {
        app.listen_level_closed_by_press = false;
    }
    let was_open = egui::Id::unique("afl_pfl_level_was_open");
    let Some(mode) = soundcraft_mix::listen_mode(app.engine.session()).filter(|_| app.ui.show_listen_level) else {
        app.ui.show_listen_level = false;
        ctx.data_mut(|d| d.insert_temp(was_open, false));
        return;
    };
    let mut open = true;
    let title = match mode {
        ListenMode::Afl => "AFL Level",
        ListenMode::Pfl => "PFL Level",
    };
    let db = soundcraft_mix::listen_level_db(app.engine.session(), mode);
    let mut pos = soundcraft_model::fader_db_to_pos(db);
    // The held peak, as the mixer's meters hold theirs.
    let peak = app.listen_meter.hold.iter().fold(0.0f32, |m, x| m.max(*x));
    let shown_db = |db: f32| if db <= LISTEN_LEVEL_RANGE_DB.0 { "-∞ dB".to_string() } else { format!("{db:+.1} dB") };
    let mut set: Option<Value> = None;
    let shown = egui::Window::new(crate::localization::text(title))
        .id(egui::Id::unique(title))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_size(vec2(280.0, 80.0))
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                let fader = ui.add(egui::Slider::new(&mut pos, 0.0..=1.0).show_value(false));
                let name = crate::localization::text(title);
                fader.widget_info(|| egui::WidgetInfo::slider(true, f64::from(soundcraft_model::fader_pos_to_db(pos)), name));
                ui.label(shown_db(soundcraft_model::fader_pos_to_db(pos)));
                if fader.changed() {
                    set = Some(json!({"mode": mode.id(), "db": soundcraft_model::fader_pos_to_db(pos)}));
                }
                if ui.button(crate::localization::text("0 dB")).clicked() {
                    set = Some(json!({"mode": mode.id(), "reset": true}));
                }
            });
            let peak_db = if peak > 0.0 { 20.0 * peak.log10() } else { LISTEN_LEVEL_RANGE_DB.0 };
            ui.label(crate::localized_format!("Peak: {level}", level = shown_db(peak_db)));
        });
    super::escape::window(ctx, &shown, &mut open);
    // A click outside closes it, once it has been shown: the click that opened it is not one.
    if ctx.data(|d| d.get_temp::<bool>(was_open)).unwrap_or(false)
        && let Some(rect) = shown.as_ref().map(|s| s.response.rect)
        && ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !rect.contains(p)))
    {
        open = false;
        app.listen_level_closed_by_press = true;
    }
    ctx.data_mut(|d| d.insert_temp(was_open, open));
    if let Some(p) = set {
        let _ = app.run("mix.afl_pfl_level", p);
    }
    app.ui.show_listen_level = open;
}

/// A Command-click (Control-click on Windows and Linux) on a Solo button in AFL or PFL: opens the
/// level window, or closes it when it is open. With Control as well on macOS, or Shift elsewhere,
/// it sets the level to 0 dB instead.
pub(crate) fn solo_level_click(app: &mut SoundApp, mods: egui::Modifiers) {
    let zero = if mods.mac_cmd { mods.ctrl } else { mods.shift };
    if zero {
        let _ = app.run("mix.afl_pfl_level", json!({"reset": true}));
    } else if app.ui.show_listen_level {
        app.ui.show_listen_level = false;
    } else {
        // The press of this very click, outside the window, has closed it: it stays closed.
        app.ui.show_listen_level = !app.listen_level_closed_by_press;
    }
}

/// A Solo Mode menu leaf: switches the mode and says so on the status line, with where AFL and PFL
/// are heard and the solos a switch to PFL cleared.
pub(crate) fn solo_mode_menu(app: &mut SoundApp, id: &str, params: Value) {
    let Ok(r) = app.run(id, params) else { return };
    let s = app.engine.session();
    let path = soundcraft_mix::afl_pfl_path_index(s).and_then(|i| s.outputs.get(i)).map(|p| p.name.clone()).unwrap_or_default();
    let cleared = r["cleared"].as_array().is_some_and(|c| !c.is_empty());
    let said = match (r["effective"].as_str(), cleared) {
        (Some("pfl"), true) => crate::localized_format!("Solo Mode: PFL (to {path}), solos cleared", path = path),
        (Some("pfl"), false) => crate::localized_format!("Solo Mode: PFL (to {path})", path = path),
        (Some("afl"), _) => crate::localized_format!("Solo Mode: AFL (to {path})", path = path),
        _ => crate::localization::text("Solo Mode: SIP").to_string(),
    };
    app.ui.say(said);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Services, SoundApp};
    use egui::Modifiers;

    /// An app with one track and a stereo "Phones" path on channels 3-4.
    fn app() -> SoundApp {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"kind": "audio", "name": "A"})).unwrap();
        app.run("setup.io", json!({"action": "create_output", "name": "Phones", "first_channel": 2, "format": "stereo"})).unwrap();
        app
    }

    #[test]
    fn a_command_click_on_solo_in_afl_opens_the_level_and_with_control_sets_0_db() {
        let mut app = app();
        let track = app.engine.session().tracks[0].id;
        let cmd = Modifiers { command: true, mac_cmd: true, ..Modifiers::NONE };
        // Solo In Place: Solo Safe, as before.
        crate::solo_mute::solo_click(&mut app, track, cmd);
        assert!(app.engine.session().tracks[0].mixer.solo_safe && !app.ui.show_listen_level);
        app.run("mix.solo_safe", json!({"track": track.0, "value": false})).unwrap();
        app.run("setup.afl_pfl_path", json!({"path": "Phones"})).unwrap();
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        crate::solo_mute::solo_click(&mut app, track, cmd);
        assert!(app.ui.show_listen_level, "the level window opens");
        crate::solo_mute::solo_click(&mut app, track, cmd);
        assert!(!app.ui.show_listen_level, "and the next one closes it");
        crate::solo_mute::solo_click(&mut app, track, cmd);
        assert!(app.ui.show_listen_level, "and the next opens it again");
        assert!(!app.engine.session().tracks[0].mixer.solo_safe && !app.engine.session().tracks[0].mixer.solo);
        app.run("mix.afl_pfl_level", json!({"db": -12})).unwrap();
        crate::solo_mute::solo_click(&mut app, track, Modifiers { ctrl: true, ..cmd });
        assert_eq!(soundcraft_mix::listen_level_db(app.engine.session(), ListenMode::Afl), 0.0, "Command-Control-click: 0 dB");
        app.run("mix.afl_pfl_level", json!({"db": -12})).unwrap();
        let windows = Modifiers { command: true, ctrl: true, shift: true, ..Modifiers::NONE };
        crate::solo_mute::solo_click(&mut app, track, windows);
        assert_eq!(soundcraft_mix::listen_level_db(app.engine.session(), ListenMode::Afl), 0.0, "Control-Shift-click: 0 dB");
    }

    #[test]
    fn the_level_window_sets_0_db_and_closes_on_a_click_outside() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        let mut app = app();
        app.run("setup.afl_pfl_path", json!({"path": "Phones"})).unwrap();
        app.run("options.solo_mode", json!({"mode": "afl"})).unwrap();
        app.run("mix.afl_pfl_level", json!({"db": -12})).unwrap();
        app.ui.show_listen_level = true;
        // The window shows the held peak, not the last poll's.
        app.listen_meter.hold[0] = 0.5;
        let mut harness = Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(vec2(900.0, 600.0))
            .build_ui_state(|ui, app: &mut SoundApp| listen_level(app, &ui.ctx().clone()), app);
        harness.run_steps(3);
        let _ = harness.get_by_role(egui::accesskit::Role::Slider);
        let _ = harness.get_by_label("Peak: -6.0 dB");
        assert!(harness.state().ui.show_listen_level, "open");
        harness.get_by_label("0 dB").click();
        harness.run_steps(2);
        assert_eq!(soundcraft_mix::listen_level_db(harness.state().engine.session(), ListenMode::Afl), 0.0);
        harness.hover_at(egui::pos2(880.0, 580.0));
        harness.event(egui::Event::PointerButton {
            pos: egui::pos2(880.0, 580.0),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        harness.run_steps(2);
        assert!(!harness.state().ui.show_listen_level, "a press outside closes it");
        // That press was a Command-click on a Solo button: its click doesn't open the window again.
        let cmd = Modifiers { command: true, mac_cmd: true, ..Modifiers::NONE };
        solo_level_click(harness.state_mut(), cmd);
        assert!(!harness.state().ui.show_listen_level, "the click that closed it leaves it closed");
        harness.event(egui::Event::PointerButton {
            pos: egui::pos2(880.0, 580.0),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
        harness.run_steps(3);
        // The next click, however soon, opens it.
        solo_level_click(harness.state_mut(), cmd);
        assert!(harness.state().ui.show_listen_level, "a new click opens it");
    }

    #[test]
    fn the_io_setup_row_and_the_solo_mode_menu_run_their_commands() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        let mut harness = Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(vec2(500.0, 300.0))
            .build_ui_state(|ui, app: &mut SoundApp| afl_pfl_path_row(app, ui, 4), app());
        harness.run_steps(2);
        harness.get_by_role(egui::accesskit::Role::ComboBox).click();
        harness.run_steps(2);
        harness.get_by_label("Phones (Stereo)").click();
        harness.run_steps(2);
        let mut app = harness.into_state();
        assert_eq!(soundcraft_mix::afl_pfl_path(app.engine.session()), Some("Phones"), "the row runs setup.afl_pfl_path");
        solo_mode_menu(&mut app, "options.solo_mode_pfl", json!({}));
        assert!(app.ui.status.contains("PFL") && app.ui.status.contains("Phones"), "{}", app.ui.status);
        solo_mode_menu(&mut app, "options.solo_mode", json!({"mode": "sip"}));
        assert!(app.ui.status.contains("SIP"), "{}", app.ui.status);
    }
}
