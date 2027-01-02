//! The EQ 1-Band window: the levels in and out beside a band with a key per filter type.

use egui::accesskit::Role;
use egui::{Key, Rect, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_model::TrackId;
use soundcraft_ui_egui::plugin_windows::window_id;
use soundcraft_ui_egui::skin::Look;
use soundcraft_ui_egui::{Services, SoundApp};

const SLOT: usize = 4;

fn harness() -> (Harness<'static, SoundApp>, TrackId) {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let track = app.engine.session().tracks[0].id;
    app.run("ui.plugin_skin", json!({"plugin": "eq_1band", "skin": "stock"})).unwrap();
    app.run("mix.insert", json!({"track": track.0, "slot": SLOT, "plugin": "eq_1band"})).unwrap();
    app.ui.plugin_windows = vec![(track, SLOT)];
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(12);
    (h, track)
}

fn window(h: &Harness<'_, SoundApp>, track: TrackId) -> Rect {
    h.ctx.memory(|m| m.area_rect(window_id((track, SLOT)))).unwrap()
}

fn kind(h: &Harness<'_, SoundApp>, track: TrackId) -> f32 {
    let insert = h.state().engine.session().track(track).unwrap().mixer.inserts[SLOT].clone().unwrap();
    insert.params.get("type").copied().unwrap_or(0.0)
}

/// The names and places of the window's controls that work its sound.
fn controls(h: &Harness<'_, SoundApp>) -> Vec<(String, Rect)> {
    let window = h.get_by(|n| n.role() == Role::Window && n.label().is_some_and(|l| l.contains("EQ 1-Band")));
    let of = |role| window.get_all_by_role(role).map(|n| (n.accesskit_node().label().unwrap_or_default(), n.rect())).collect::<Vec<_>>();
    [of(Role::Slider), of(Role::RadioButton), of(Role::CheckBox)].concat()
}

/// The strip's header has no room for the track: its name for screen readers and the plugin's hint say it.
#[test]
fn the_window_still_says_its_track() {
    let (mut h, track) = harness();
    let name = h.state().engine.session().track(track).unwrap().name.clone();
    let window = h.get_by(|n| n.role() == Role::Window && n.label().is_some_and(|l| l.contains("EQ 1-Band")));
    let whole = window.accesskit_node().label().unwrap();
    assert!(whole.contains(&name));

    let hint = |h: &Harness<'_, SoundApp>| h.query_all_by_role(Role::Tooltip).any(|tooltip| tooltip.query_by_label_contains(&name).is_some());
    assert!(!hint(&h));
    h.get_by_label("EQ 1-Band, Plugin").hover();
    h.run_steps(40);
    assert!(hint(&h), "the title's hint");
}

#[test]
fn every_look_has_the_same_controls_in_the_same_places() {
    let (mut h, _) = harness();
    let first = controls(&h);
    for look in Look::ALL {
        h.state_mut().run("ui.plugin_skin", json!({"plugin": "eq_1band", "skin": look.id()})).unwrap();
        h.run_steps(6);
        assert_eq!(controls(&h), first, "{look:?}");
    }
}

#[test]
fn a_curve_key_picks_the_type_with_the_keyboard_in_one_undo_step() {
    let (mut h, track) = harness();
    let steps = h.state().engine.undo_history().len();
    h.get_by_role_and_label(Role::RadioButton, "High Pass, Type").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert_eq!(kind(&h, track), 3.0);
    assert_eq!(h.state().engine.undo_history().len(), steps + 1);
    let on = |name: &str| h.get_by_role_and_label(Role::RadioButton, name).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True);
    assert!(on("High Pass, Type") && !on("Peak, Type"));
}

#[test]
fn gain_says_when_the_type_has_no_use_for_it() {
    let (mut h, track) = harness();
    let unused = |h: &Harness<'_, SoundApp>| controls(h).iter().any(|(name, _)| name.contains("Gain, not used by this type"));
    for (choice, without) in [(0, false), (1, false), (2, false), (3, true), (4, true), (5, true), (6, true)] {
        h.state_mut().run("mix.insert_param", json!({"track": track.0, "slot": SLOT, "param": "type", "value": choice})).unwrap();
        h.run_steps(2);
        assert_eq!(unused(&h), without, "type {choice}");
    }
}

/// A cut has its slope where the other types have their Q. In an EQ from a session saved before the slopes it has its Q,
/// which is heard there.
#[test]
fn a_cut_has_a_slope_in_place_of_its_q() {
    let (mut h, track) = harness();
    let set = |h: &mut Harness<'_, SoundApp>, param: &str, value: f32| {
        h.state_mut().run("mix.insert_param", json!({"track": track.0, "slot": SLOT, "param": param, "value": value})).unwrap();
        h.run_steps(3);
    };
    let has = |h: &Harness<'_, SoundApp>, what: &str| controls(h).iter().any(|(name, _)| name.contains(what));
    for (kind, cut) in [(0.0, false), (3.0, true), (4.0, true), (5.0, false)] {
        set(&mut h, "type", kind);
        assert_eq!((has(&h, ", Slope"), controls(&h).iter().any(|(name, _)| name == "Q")), (cut, !cut), "type {kind}: {:?}", controls(&h));
    }
    set(&mut h, "type", 3.0);
    h.get_by_role_and_label(Role::RadioButton, "24 dB/oct, Slope").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(2);
    let insert = |h: &Harness<'_, SoundApp>| h.state().engine.session().track(track).unwrap().mixer.inserts[SLOT].clone().unwrap();
    assert_eq!(insert(&h).params["slope"], 3.0);

    h.state_mut().engine.session_mut().track_mut(track).unwrap().mixer.inserts[SLOT].as_mut().unwrap().params.remove("shape");
    h.run_steps(3);
    assert!(!has(&h, ", Slope") && controls(&h).iter().any(|(name, _)| name == "Q"), "{:?}", controls(&h));
}

/// Neither longer words nor a long preset name makes the strip wider or pushes a button out of it.
#[test]
fn the_strip_keeps_its_size() {
    let (mut h, track) = harness();
    let first = window(&h, track);
    let check = |h: &mut Harness<'_, SoundApp>, what: &str| {
        h.run_steps(12);
        let now = window(h, track);
        assert_eq!(now.size().round(), first.size().round(), "{what}");
        let layer = egui::LayerId::new(egui::Order::Middle, window_id((track, SLOT)));
        assert!(h.ctx.memory(|m| m.areas().is_visible(&layer)), "{what}");
    };
    h.state_mut().engine.session_mut().track_mut(track).unwrap().mixer.inserts[SLOT].as_mut().unwrap().preset =
        "A preset with a name that is far too long for a window this narrow".into();
    check(&mut h, "a long preset name");
    for name in ["Bypass", ", Presets", "More", "Close window"] {
        let button = h.get_by(|n| n.role() == Role::Button && n.label().is_some_and(|l| l.ends_with(name))).rect();
        assert!(first.contains_rect(button), "{name}: {button} in {first}");
    }
    h.state_mut().run("mix.insert_bypass", json!({"track": track.0, "slot": SLOT})).unwrap();
    check(&mut h, "bypassed");
    for language in ["pt-BR", "fi", "de"] {
        h.state_mut().run("ui.language", json!({"language": language})).unwrap();
        check(&mut h, language);
    }
}

/// The next plugin in the slot opens as wide as in a window of its own, and the strip narrow again after it.
#[test]
fn the_next_plugin_in_the_slot_gets_a_size_of_its_own() {
    let (mut h, track) = harness();
    let strip = window(&h, track).size().round();
    for plugin in ["saturator", "eq_7band"] {
        h.state_mut().run("mix.insert", json!({"track": track.0, "slot": SLOT, "plugin": plugin})).unwrap();
        h.run_steps(12);
        assert!(window(&h, track).width() > strip.x * 1.1, "{plugin}: {}", window(&h, track));
        h.state_mut().run("mix.insert", json!({"track": track.0, "slot": SLOT, "plugin": "eq_1band"})).unwrap();
        h.run_steps(12);
        assert_eq!(window(&h, track).size().round(), strip, "after {plugin}");
    }
}
