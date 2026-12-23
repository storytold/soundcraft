//! #2337: an instrument or MIDI track's insert menu also offers the instruments, in a group of
//! their own; picking one loads it as the track's instrument and shows the Instrument section.
//! Tracks that host no instrument keep the effects-only menu.

use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

fn harness(kind: &str) -> Harness<'static, SoundApp> {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"name": "Keys", "kind": kind})).unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    app.ui.window = MainWindow::Mix;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

/// The slot's quick menu: a right-click away (a click on an empty slot opens the plugin browser).
fn open_insert_menu(h: &mut Harness<SoundApp>) {
    h.get_by_label("Insert A for Keys").click_secondary();
    h.run_steps(3);
}

/// A built-in instrument other than the one a new instrument track starts with.
fn other_instrument(h: &Harness<SoundApp>) -> &'static soundcraft_dsp::PluginInfo {
    let current = h.state().engine.session().tracks[0].instrument.as_ref().map(|i| i.plugin.clone());
    soundcraft_dsp::plugins().iter().copied().find(|p| p.is_instrument && Some(p.id) != current.as_deref()).unwrap()
}

#[test]
fn an_instrument_or_midi_tracks_insert_menu_loads_an_instrument() {
    for kind in ["instrument", "midi"] {
        let mut h = harness(kind);
        let pick = other_instrument(&h);
        assert!(!h.state().ui.mix_views.iter().any(|v| v == "instruments"), "the Instrument section starts hidden");
        open_insert_menu(&mut h);
        h.get_by_label("Instruments").hover();
        h.run_steps(3);
        h.get_by_label(pick.name).click();
        h.run_steps(3);
        let track = &h.state().engine.session().tracks[0];
        assert_eq!(track.instrument.as_ref().map(|i| i.plugin.as_str()), Some(pick.id), "{kind}: loaded as the track's instrument");
        assert!(track.mixer.inserts.iter().all(Option::is_none), "{kind}: not placed in the insert slot");
        assert!(h.state().ui.mix_views.iter().any(|v| v == "instruments"), "{kind}: the Instrument section is shown");
    }
}

#[test]
fn searching_a_midi_tracks_insert_menu_finds_instruments() {
    let mut h = harness("midi");
    let pick = other_instrument(&h);
    open_insert_menu(&mut h);
    h.event(egui::Event::Text(pick.name.into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    let track = &h.state().engine.session().tracks[0];
    assert_eq!(track.instrument.as_ref().map(|i| i.plugin.as_str()), Some(pick.id));
    assert!(track.mixer.inserts.iter().all(Option::is_none));
}

/// Picking the instrument the track already plays keeps its settings, as the Instrument section does (#2881).
#[test]
fn picking_the_held_instrument_in_the_insert_menu_keeps_its_settings() {
    let mut h = harness("instrument");
    let p = other_instrument(&h);
    let param = p.params.first().expect("a built-in instrument with a parameter");
    let value = if param.default == param.max { param.min } else { param.max };
    let track = h.state().engine.session().tracks[0].id;
    h.state_mut().run("mix.instrument", json!({"track": track.0, "plugin": p.id, "params": {param.id: value}})).unwrap();
    h.run_steps(2);
    open_insert_menu(&mut h);
    h.event(egui::Event::Text(p.name.into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    let held = h.state().engine.session().tracks[0].instrument.clone().unwrap();
    assert_eq!((held.plugin.as_str(), held.params.get(param.id).copied()), (p.id, Some(value)), "{}", h.state().ui.status);
}

#[test]
fn tracks_without_an_instrument_keep_the_effects_menu() {
    for kind in ["audio", "aux"] {
        let mut h = harness(kind);
        open_insert_menu(&mut h);
        assert!(h.query_by_label("Instruments").is_none(), "a {kind} track's insert menu lists no instruments");
    }
}

/// The search field (where focus starts) and the slot say the track modifiers reach more tracks
/// for an effect only: on a track whose menu lists instruments they say an instrument stays on
/// this track, and a track whose menu lists none says nothing about instruments.
#[test]
fn the_menu_tells_instrument_picks_from_effects() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT;
    let descriptions = |h: &Harness<SoundApp>| {
        let slot = h.get_by_label("Insert A for Keys").accesskit_node().description().unwrap_or_default().to_string();
        let search = h.query_all_by_role(Role::TextInput).filter_map(|n| n.accesskit_node().description()).collect::<Vec<_>>();
        (slot, search)
    };
    for kind in ["midi", "instrument", "audio"] {
        let mut h = harness(kind);
        open_insert_menu(&mut h);
        let (slot, search) = descriptions(&h);
        let search = search.into_iter().find(|d| d.contains("all tracks")).unwrap_or_default();
        for d in [&slot, &search] {
            assert!(d.contains("selected tracks") && d.contains("all tracks"), "{kind}: still says how to reach more tracks: {d:?}");
            let instrument_kept = d.contains("instrument goes on this track only");
            assert_eq!(instrument_kept, kind != "audio", "{kind}: says an instrument stays on this track only where it lists instruments: {d:?}");
        }
    }
}
