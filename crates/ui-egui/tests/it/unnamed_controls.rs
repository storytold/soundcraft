//! Controls that used to be Tab stops without a name: the tabs under the tracks, the track list's show dots and the
//! Mix window's typed-in values. Each is found by its name here and used from the keyboard alone.
use egui::accesskit::{Action, Role, Toggled};
use egui::{Key, Pos2, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable, by};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

fn harness() -> Harness<'static, SoundApp> {
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1600.0, 1000.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

fn press(h: &mut Harness<'_, SoundApp>, role: Role, label: &str) {
    h.get_by_role_and_label(role, label).focus();
    h.run_steps(1);
    h.key_press(Key::Enter);
    h.run_steps(3);
}

fn on(h: &Harness<'_, SoundApp>, role: Role, label: &str) -> bool {
    h.get_by_role_and_label(role, label).accesskit_node().toggled() == Some(Toggled::True)
}

#[test]
fn the_tabs_under_the_tracks_say_what_they_are_and_whether_they_are_open() {
    let mut h = harness();
    for tab in ["MIDI EDITOR", "MEMORY LOCATIONS", "UNDO HISTORY"] {
        let before = on(&h, Role::Button, tab);
        press(&mut h, Role::Button, tab);
        assert_ne!(on(&h, Role::Button, tab), before, "{tab}");
    }
}

#[test]
fn the_dot_in_the_track_list_shows_and_hides_its_track() {
    let mut h = harness();
    let hidden = |h: &Harness<'_, SoundApp>| h.state().engine.session().tracks.iter().find(|t| t.name == "Snare").unwrap().hidden;
    assert!(on(&h, Role::CheckBox, "Show Snare") && !hidden(&h));
    press(&mut h, Role::CheckBox, "Show Snare");
    assert!(!on(&h, Role::CheckBox, "Show Snare") && hidden(&h));
    press(&mut h, Role::CheckBox, "Show Snare");
    assert!(on(&h, Role::CheckBox, "Show Snare") && !hidden(&h));
}

#[test]
fn a_pan_is_typed_in_the_mix_window_without_the_mouse() {
    let mut h = harness();
    h.state_mut().run("window.mix", json!({"value": true})).unwrap();
    h.run_steps(4);
    let pan = |h: &Harness<'_, SoundApp>| h.state().engine.session().tracks.iter().find(|t| t.name == "Snare").unwrap().mixer.pan[0];
    let before = pan(&h);
    let said = h.get_by_role_and_label(Role::Button, "Type Snare pan 1").accesskit_node().value();
    assert!(said.is_some_and(|v| !v.is_empty()), "the button says the current value");
    press(&mut h, Role::Button, "Type Snare pan 1");
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
    h.event(egui::Event::Text("-20".into()));
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(pan(&h) < before && (pan(&h) + 0.2).abs() < 0.01, "{}", pan(&h));
}

/// The volume under a Mix fader is typed from the keyboard alone, and its button says the current value.
#[test]
fn a_volume_is_typed_in_the_mix_window_without_the_mouse() {
    let mut h = harness();
    h.state_mut().run("window.mix", json!({"value": true})).unwrap();
    h.run_steps(4);
    let volume = |h: &Harness<'_, SoundApp>| h.state().engine.session().tracks.iter().find(|t| t.name == "Snare").unwrap().mixer.volume_db;
    let said = h.get_by_role_and_label(Role::Button, "Type Snare volume").accesskit_node().value();
    assert_eq!(said.as_deref(), Some("-4.0"));
    press(&mut h, Role::Button, "Type Snare volume");
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
    h.event(egui::Event::Text("-20".into()));
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!((volume(&h) + 20.0).abs() < 0.01, "{}", volume(&h));
}

/// Typed in without the mouse, the button has the focus again, and one long press of Enter counts once. After a click
/// the keys are the session's again.
#[test]
fn a_typed_value_gives_the_focus_back_to_the_button_that_opened_it() {
    let held = |h: &mut Harness<'_, SoundApp>, pressed| {
        h.event(egui::Event::Key { key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE });
        h.run_steps(3);
    };
    for mouse in [false, true] {
        let mut h = harness();
        h.state_mut().run("window.mix", json!({"value": true})).unwrap();
        h.run_steps(4);
        let name = "Type Snare pan 1";
        let button = |h: &Harness<'_, SoundApp>| h.query_by_role_and_label(Role::Button, name).map(|n| n.accesskit_node().is_focused());
        if mouse {
            let pos = h.get_by_role_and_label(Role::Button, name).rect().center();
            h.event(egui::Event::PointerMoved(pos));
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            }
            h.run_steps(3);
        } else {
            h.get_by_role_and_label(Role::Button, name).focus();
            h.run_steps(1);
            (0..4).for_each(|_| held(&mut h, true));
            held(&mut h, false);
        }
        assert_eq!(button(&h), None, "the field is open");
        (0..4).for_each(|_| held(&mut h, true));
        held(&mut h, false);
        assert_eq!(button(&h), Some(!mouse), "opened with the mouse: {mouse}");
    }
}

/// Every pan knob in the Mix window says which track it pans, and which side of a stereo track.
#[test]
fn no_two_pan_knobs_in_the_mix_window_have_the_same_name() {
    let mut h = harness();
    h.state_mut().run("window.mix", json!({"value": true})).unwrap();
    h.run_steps(4);
    let named = |n: &egui_kittest::Node<'_>| n.accesskit_node().label().unwrap_or_default();
    let knobs: Vec<String> = h.query_all_by_label_contains("(drag; double-click centres)").map(|n| named(&n)).collect();
    let distinct: std::collections::BTreeSet<&String> = knobs.iter().collect();
    assert!(distinct.len() > 2 && distinct.len() == knobs.len(), "{knobs:?}");
    let tracks: Vec<String> = h.state().engine.session().tracks.iter().map(|t| format!("{} pan ", t.name)).collect();
    assert!(knobs.iter().all(|k| tracks.iter().any(|t| k.starts_with(t))), "{knobs:?}");
}

/// Whether Tab stops at something without a name that lies under `at`.
fn silent_stop_at(h: &Harness<'_, SoundApp>, at: Pos2) -> bool {
    let silent = by().predicate(|n| {
        let named = |text: Option<String>| text.is_some_and(|text| !text.trim().is_empty());
        n.data().supports_action(Action::Focus) && !named(n.label()) && !named(n.value())
    });
    h.query_all(silent).any(|n| n.rect().contains(at))
}

/// Rulers, scroll bars, the track lanes, the space beside the mixer strips and what covers the window behind Preferences: a key did
/// nothing on them, so Tab passes them.
#[test]
fn tab_passes_what_only_the_pointer_works() {
    let mut h = harness();
    for ruler in ["min_secs", "key"] {
        h.state_mut().run("view.ruler", json!({"ruler": ruler, "visible": true})).unwrap();
    }
    h.run_steps(3);
    for (role, name) in [
        (Role::Label, "Bars|Beats"),
        (Role::Label, "Min:Secs"),
        // Its keys are Tab stops of their own, in a group with the ruler's name.
        (Role::Group, "Key"),
        (Role::ScrollBar, "Scroll the timeline"),
        (Role::ScrollBar, "Scroll the tracks"),
    ] {
        let node = h.get_by_role_and_label(role, name);
        assert!(!node.accesskit_node().data().supports_action(Action::Focus), "{name}");
    }
    assert!(!silent_stop_at(&h, pos2(800.0, 350.0)), "a track's lane");

    soundcraft_ui_egui::menus::invoke_menu(h.state_mut(), "setup.preferences", "Setup > Preferences...");
    h.run_steps(4);
    assert!(h.query_by_role_and_label(Role::Window, "Settings").is_some());
    assert!(!silent_stop_at(&h, pos2(2.0, 998.0)), "behind Settings");

    let mut h = harness();
    h.state_mut().run("window.mix", json!({"value": true})).unwrap();
    h.run_steps(4);
    assert!(!silent_stop_at(&h, pos2(1500.0, 500.0)), "beside the strips");
}

fn value(h: &Harness<'_, SoundApp>, role: Role, label: &str) -> String {
    h.get_by_role_and_label(role, label).accesskit_node().value().unwrap_or_default()
}

/// A demo session with `plugin` in the first free insert slot of its first audio track, its window open.
fn with_plugin_window(plugin: &str) -> (Harness<'static, SoundApp>, u64, usize) {
    let mut h = harness();
    let (track, slot) = h
        .state()
        .engine
        .session()
        .tracks
        .iter()
        .filter(|t| t.clips().iter().any(soundcraft_model::Clip::is_audio))
        .find_map(|t| Some((t.id.0, t.mixer.inserts.iter().position(Option::is_none)?)))
        .expect("a free insert slot");
    h.state_mut().run("mix.insert", json!({"track": track, "slot": slot, "plugin": plugin})).unwrap();
    h.state_mut().run("window.plugin", json!({"track": track, "slot": slot})).unwrap();
    h.run_steps(6);
    (h, track, slot)
}

/// An on/off setting is drawn as a slider with the word beside it: the control itself says the word.
#[test]
fn a_plugin_setting_says_the_value_drawn_beside_it() {
    let (mut h, track, slot) = with_plugin_window("channel_strip");
    let set = |h: &mut Harness<'_, SoundApp>, param: &str, x: f32| {
        h.state_mut().run("mix.insert_param", json!({"track": track, "slot": slot, "param": param, "value": x})).unwrap();
        h.run_steps(3);
    };
    let info = soundcraft_dsp::plugin_info("channel_strip").unwrap();
    let switch = info.params.iter().find(|p| p.unit == soundcraft_dsp::Unit::Toggle).expect("an on/off setting");
    for x in [0.0, 1.0] {
        set(&mut h, switch.id, x);
        assert_eq!(value(&h, Role::Slider, switch.name), switch.format(x));
    }
    let level = info.params.iter().find(|p| p.unit == soundcraft_dsp::Unit::Db).expect("a level");
    set(&mut h, level.id, level.min);
    // The decimal separator is the system's: a comma on a Dutch Mac.
    assert_eq!(value(&h, Role::Slider, level.name).replace(',', "."), level.format(level.min), "with its unit");
}

#[test]
fn a_plugin_window_says_whether_the_plugin_is_bypassed() {
    let (mut h, ..) = with_plugin_window("compressor");
    assert!(!on(&h, Role::Button, "Bypass"));
    press(&mut h, Role::Button, "Bypass");
    assert!(on(&h, Role::Button, "Bypass"));
}

#[test]
fn the_presets_button_says_it_opens_a_menu() {
    let (mut h, ..) = with_plugin_window("compressor");
    let open = |h: &Harness<'_, SoundApp>| h.get_by_role_and_label(Role::Button, "Factory Default, Presets").accesskit_node().data().is_expanded();
    assert_eq!(open(&h), Some(false));
    press(&mut h, Role::Button, "Factory Default, Presets");
    assert_eq!(open(&h), Some(true));
}

#[test]
fn a_delete_button_in_io_setup_names_its_bus() {
    let mut h = harness();
    for name in ["Verb A", "Verb B"] {
        h.state_mut().run("mix.new_bus", json!({"name": name})).unwrap();
    }
    h.state_mut().run("window.io_setup", json!({"value": true})).unwrap();
    h.run_steps(4);
    press(&mut h, Role::Button, "Delete bus Verb B");
    let left: Vec<String> = h.state().engine.session().busses.iter().map(|b| b.name.clone()).collect();
    assert!(left.iter().any(|n| n == "Verb A") && !left.iter().any(|n| n == "Verb B"), "{left:?}");
}

#[test]
fn a_delete_button_in_io_setup_names_its_output() {
    let mut h = harness();
    for (name, first) in [("Cue A", 2), ("Cue B", 4)] {
        h.state_mut().run("setup.io", json!({"action": "create_output", "name": name, "first_channel": first})).unwrap();
    }
    h.state_mut().run("window.io_setup", json!({"value": true})).unwrap();
    h.run_steps(4);
    press(&mut h, Role::Button, "Delete output Cue B");
    let left: Vec<&str> = h.state().engine.session().outputs.iter().map(|o| o.name.as_str()).collect();
    assert!(left.contains(&"Cue A") && !left.contains(&"Cue B"), "{left:?}");
}

#[test]
fn a_clip_effect_says_its_value_with_its_unit() {
    let mut h = harness();
    let clip = h.state().engine.session().tracks.iter().flat_map(|t| t.clips()).find(|c| c.is_audio()).expect("an audio clip").id;
    h.state_mut().run("edit.select", json!({"clips": [clip.0]})).unwrap();
    h.state_mut().run("window.clip_effects", json!({"value": true})).unwrap();
    h.run_steps(4);
    let threshold = soundcraft_dsp::CLIP_COMP_INFO.params.iter().find(|p| p.unit == soundcraft_dsp::Unit::Db).unwrap();
    assert_eq!(value(&h, Role::Slider, threshold.name), threshold.format(threshold.default));
    // The gain below them says its decibels the way the compressor's decibel values do.
    assert_eq!(value(&h, Role::Slider, "Clip effects gain (dB)"), "0.0 dB");

    // The number box beside it, one Tab on, says what is typed in it.
    h.get_by_role_and_label(Role::Slider, threshold.name).focus();
    h.run_steps(2);
    h.key_press(Key::Tab);
    h.run_steps(3);
    for typed in ["-", "-1"] {
        h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
        h.event(egui::Event::Text(typed.into()));
        h.run_steps(2);
        let focused = h.get_all(by().predicate(|n| n.is_focused())).next().expect("the number box");
        assert_eq!(focused.accesskit_node().value().as_deref(), Some(typed));
    }
}

#[test]
fn the_keys_beside_the_ruler_names_work_from_the_keyboard() {
    let mut h = harness();
    let editor = |h: &Harness<'_, SoundApp>| h.state().engine.session().edit.flag("view.ruler.tempo_editor");
    assert!(!editor(&h));
    press(&mut h, Role::Button, "Tempo Editor");
    assert!(editor(&h), "Enter opens the tempo editor");
    assert!(on(&h, Role::Button, "Tempo Editor"), "the key says it is open");
    press(&mut h, Role::Button, "Tempo Editor");
    assert!(!editor(&h));
    for add in ["Add Tempo Change", "Add Marker"] {
        assert!(h.state().dialogs.open_name().is_none(), "{add}");
        press(&mut h, Role::Button, add);
        assert!(h.state().dialogs.open_name().is_some(), "{add} opens its dialog");
        h.key_press(Key::Escape);
        h.run_steps(3);
    }
    press(&mut h, Role::Button, "Add Meter Change");
    assert!(h.state().ui.show_time_ops);
}

#[test]
fn a_ruler_is_made_the_main_one_from_the_keyboard() {
    let mut h = harness();
    for (name, other, id) in [("Min:Secs", "Bars|Beats", "min_secs"), ("Bars|Beats", "Min:Secs", "bars_beats")] {
        press(&mut h, Role::RadioButton, name);
        assert_eq!(h.state().engine.session().edit.main_counter.id(), id);
        assert!(on(&h, Role::RadioButton, name) && !on(&h, Role::RadioButton, other), "{name} says it is the main one");
        assert!(h.get_by_role_and_label(Role::RadioButton, name).is_focused(), "{name} keeps the keyboard");
    }
    h.key_press_modifiers(egui::Modifiers::SHIFT, Key::Tab);
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::ComboBox, "Rulers").is_focused(), "the rulers menu comes right before the main ruler's name");
}

#[test]
fn the_ruler_and_column_menus_work_from_the_keyboard() {
    let mut h = harness();
    let open = |h: &Harness<'_, SoundApp>, menu: &str| h.get_by_role_and_label(Role::ComboBox, menu).accesskit_node().data().is_expanded();
    // The first item: the main ruler's is disabled, so the one after it.
    for (menu, first) in [("Rulers", "Min:Secs"), ("Views", "Comments")] {
        assert_eq!(open(&h, menu), Some(false), "{menu}");
        press(&mut h, Role::ComboBox, menu);
        assert_eq!(open(&h, menu), Some(true), "{menu} says it is open");
        assert!(h.get_by_role_and_label(Role::CheckBox, first).is_focused(), "{menu} gives {first} the keyboard");
        let before = on(&h, Role::CheckBox, first);
        h.key_press(Key::Space);
        h.run_steps(3);
        assert_ne!(on(&h, Role::CheckBox, first), before, "{first}");
        h.key_press(Key::Escape);
        h.run_steps(3);
        assert_eq!(open(&h, menu), Some(false), "Escape closes {menu}");
        assert!(h.get_by_role_and_label(Role::ComboBox, menu).is_focused(), "{menu} has the keyboard back");
    }
}
