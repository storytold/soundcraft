//! Opening an insert, instrument, send or I/O menu gives its search field the keyboard: typing
//! filters at once, Up/Down move through the matches and Enter picks one.

use egui::accesskit::Role;
use egui::{Key, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_model::Route;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

fn harness(engine: soundcraft_engine::Engine) -> Harness<'static, SoundApp> {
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

fn open(h: &mut Harness<SoundApp>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

/// An insert slot's quick menu: a right-click (a click on an empty slot opens the slot panel).
fn open_quick(h: &mut Harness<SoundApp>, label: &str) {
    h.get_by_label(label).click_secondary();
    h.run_steps(3);
}

fn type_text(h: &mut Harness<SoundApp>, text: &str) {
    h.event(egui::Event::Text(text.into()));
    h.run_steps(2);
}

fn press(h: &mut Harness<SoundApp>, key: Key) {
    h.key_press(key);
    h.run_steps(2);
}

/// Built-in plugins whose name holds `text`, as the search lists them.
fn built_in(instruments: bool, text: &str) -> Vec<&'static soundcraft_dsp::PluginInfo> {
    let mut found: Vec<_> =
        soundcraft_dsp::plugins().iter().copied().filter(|p| p.is_instrument == instruments && p.name.to_lowercase().contains(text)).collect();
    found.sort_by_key(|p| p.name.to_lowercase());
    found
}

fn vox() -> soundcraft_engine::Engine {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"name": "Vox"})).unwrap();
    engine
}

/// Typing filters the insert menu immediately, a click in the search keeps it open, and arrow keys plus Enter choose
/// the highlighted plugin.
#[test]
fn an_insert_menu_searches_as_soon_as_it_opens() {
    let reverbs = built_in(false, "reverb");
    assert!(reverbs.len() >= 2, "the test needs two built-in reverbs");
    let mut h = harness(vox());
    open_quick(&mut h, "Insert A for Vox");
    type_text(&mut h, "reverb");
    assert!(h.query_by_label(reverbs[0].name).is_some(), "typing went to the search");
    assert!(h.query_by_label_contains("Dynamics").is_none(), "the matches replace the categories");

    h.get_by_role(Role::TextInput).click();
    h.run_steps(3);
    assert!(h.query_by_label(reverbs[0].name).is_some(), "a click in the field keeps the menu open");

    press(&mut h, Key::ArrowUp);
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::Enter);
    let insert = h.state().engine.session().tracks[0].mixer.inserts[0].clone().expect("Enter inserts the highlighted plugin");
    assert_eq!(insert.plugin, reverbs[1].id);
    assert!(h.query_by_label(reverbs[0].name).is_none(), "picking closes the menu");
}

/// Reopening a menu clears its old search, Escape closes it, and Enter with no matches picks nothing.
#[test]
fn a_menu_opens_with_an_empty_search() {
    let mut h = harness(vox());
    open_quick(&mut h, "Insert B for Vox");
    type_text(&mut h, "reverb");
    press(&mut h, Key::Escape);
    assert!(h.query_by_label(built_in(false, "reverb")[0].name).is_none(), "Escape closes the menu");

    open_quick(&mut h, "Insert B for Vox");
    let category = format!("{:?}", soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap().category);
    assert!(h.query_by_label_contains(&category).is_some(), "the old search is gone, so the categories show");
    type_text(&mut h, "zzzz");
    assert!(h.query_by_label("No matches").is_some());
    press(&mut h, Key::Enter);
    assert!(h.state().engine.session().tracks[0].mixer.inserts.iter().all(Option::is_none), "Enter without a match picks nothing");
}

/// Choosing a plugin from a category closes the menu, whether it was opened on the empty slot or on the now-filled
/// slot (a secondary click both times: a primary click on an empty slot opens the slot panel).
#[test]
fn picks_without_the_search_still_close_the_menu() {
    let first = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap();
    let other = soundcraft_dsp::plugins().iter().find(|p| p.category == first.category && p.id != first.id).unwrap();
    let category = format!("{:?}", first.category);
    let mut h = harness(vox());
    for (plugin, click) in [(first, egui::PointerButton::Secondary), (other, egui::PointerButton::Secondary)] {
        h.get_by_label("Insert C for Vox").click_button(click);
        h.run_steps(3);
        h.get_by_label(&category).hover();
        h.run_steps(3);
        h.get_by_label(plugin.name).click();
        h.run_steps(3);
        assert_eq!(h.state().engine.session().tracks[0].mixer.inserts[2].as_ref().unwrap().plugin, plugin.id);
        assert!(h.query_by_label(&category).is_none(), "a plugin from a category closes the menu");
    }
    // The picks opened the plugin's window (#486), whose Bypass button would match the menu's.
    h.state_mut().ui.plugin_windows.clear();
    h.run_steps(2);

    for (item, bypassed) in [("Bypass", Some(true)), ("no insert", None)] {
        h.get_by_label("Insert C for Vox").click_secondary();
        h.run_steps(3);
        h.get_by_label(item).click();
        h.run_steps(3);
        assert_eq!(h.state().engine.session().tracks[0].mixer.inserts[2].as_ref().map(|i| i.bypass), bypassed);
        assert!(h.query_by_label(item).is_none(), "{item} closes the menu");
    }
}

/// Typing filters an instrument menu immediately and Enter inserts the highlighted built-in instrument.
#[test]
fn an_instrument_menu_searches_as_soon_as_it_opens() {
    let drums = built_in(true, "drum");
    assert!(!drums.is_empty(), "the test needs a built-in drum instrument");
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap();
    let mut h = harness(engine);
    h.state_mut().ui.mix_views.push("instruments".into());
    h.run_steps(2);
    // A new instrument track has a built-in instrument: a click opens its window (#2242), and
    // right-click opens the picker, as on a used insert.
    h.get_by_label("Instrument for Keys").click_secondary();
    h.run_steps(3);
    type_text(&mut h, "drum");
    press(&mut h, Key::Enter);
    let instrument = h.state().engine.session().tracks[0].instrument.clone().unwrap();
    assert_eq!(instrument.plugin, drums[0].id);
    assert!(h.query_by_label(drums[0].name).is_none(), "picking closes the menu");
}

/// Send and output menus filter buses as soon as they open, and Enter routes to the highlighted bus.
#[test]
fn send_and_output_menus_search_buses_as_soon_as_they_open() {
    let mut engine = vox();
    let vox = engine.session().tracks[0].id;
    for (slot, bus) in [(0, "Verb"), (1, "Delay")] {
        engine.execute("mix.new_bus", &json!({"name": bus})).unwrap();
        engine.execute("mix.send", &json!({"track": vox.0, "slot": slot, "bus": bus})).unwrap();
    }
    let mut h = harness(engine);
    let bus = |h: &Harness<SoundApp>, name: &str| h.state().engine.session().busses.iter().find(|b| b.name == name).unwrap().id;

    open(&mut h, "c, Send C for Vox");
    type_text(&mut h, "del");
    assert!(h.query_by_label("Verb").is_none());
    press(&mut h, Key::Enter);
    let send = h.state().engine.session().tracks[0].mixer.sends[2].clone().expect("Enter picks the bus");
    assert_eq!(send.target, Route::Bus(bus(&h, "Delay")));

    open(&mut h, "Output for Vox");
    type_text(&mut h, "ver");
    press(&mut h, Key::Enter);
    assert_eq!(h.state().engine.session().tracks[0].mixer.output, Route::Bus(bus(&h, "Verb")));
}

/// Browsing categories keeps the route unchanged until an actual destination is chosen.
#[test]
fn output_menu_groups_destinations_without_changing_their_routes() {
    let mut engine = vox();
    engine.execute("mix.new_bus", &json!({"name": "Vocal Room"})).unwrap();
    let bus = engine.session().bus_by_name("Vocal Room").unwrap().id;
    let main = engine.session().outputs[0].name.clone();
    let mut h = harness(engine);

    open(&mut h, "Output for Vox");
    let bus_button = h.get_by_label("Bus");
    assert_eq!(bus_button.accesskit_node().data().is_expanded(), Some(false));
    assert!(h.query_by_label("Vocal Room").is_none());
    assert!(h.query_by_label(&main).is_none());
    h.get_by_label("Bus").hover();
    h.run_steps(3);
    assert_eq!(h.get_by_label("Bus").accesskit_node().data().is_expanded(), Some(true));
    assert_eq!(h.state().engine.session().tracks[0].mixer.output, Route::Main);
    h.get_by_label("Vocal Room").click();
    h.run_steps(3);
    assert_eq!(h.state().engine.session().tracks[0].mixer.output, Route::Bus(bus));

    open(&mut h, "Output for Vox");
    h.get_by_label("Output").focus();
    h.run_steps(1);
    assert!(h.get_by_label("Output").is_focused(), "the submenu trigger receives focus before Enter");
    press(&mut h, Key::Enter);
    assert_eq!(h.get_by_label("Output").accesskit_node().data().is_expanded(), Some(true));
    assert!(h.query_by_label(&main).is_some(), "the expanded Output submenu exposes Main");
    press(&mut h, Key::ArrowLeft);
    assert_eq!(h.get_by_label("Output").accesskit_node().data().is_expanded(), Some(false));
    assert!(h.query_by_label(&main).is_none(), "the collapsed Output submenu hides Main");
    h.get_by_label("Output").hover();
    h.run_steps(3);
    h.get_by_label(&main).click();
    h.run_steps(3);
    assert_eq!(h.state().engine.session().tracks[0].mixer.output, Route::Main);
    assert_eq!(h.state().engine.session().busses.len(), 1);
}

/// The I/O menus' search finds the hardware inputs, the main output and "no input/output", not just buses.
#[test]
fn io_menus_search_every_route_not_just_buses() {
    let mut h = harness(vox());
    open(&mut h, "Input for Vox");
    type_text(&mut h, "in 3");
    assert!(h.query_by_label("In 4").is_none(), "only the matches are listed");
    press(&mut h, Key::Enter);
    assert_eq!(h.state().engine.session().tracks[0].mixer.input, Route::Hardware("In 3".into()));

    open(&mut h, "Output for Vox");
    type_text(&mut h, "no out");
    press(&mut h, Key::Enter);
    assert_eq!(h.state().engine.session().tracks[0].mixer.output, Route::None);

    let main = h.state().engine.session().outputs.first().map_or_else(|| "Out 1-2".to_string(), |o| o.name.clone());
    open(&mut h, "Output for Vox");
    type_text(&mut h, &main.to_lowercase());
    press(&mut h, Key::Enter);
    assert_eq!(h.state().engine.session().tracks[0].mixer.output, Route::Main);
}

/// Scripted typing and Enter reach a menu search even when the host window is unfocused.
#[test]
fn scripted_keys_reach_the_search_with_the_window_in_the_background() {
    let plates = built_in(false, "plate");
    let mut h = harness(vox());
    h.input_mut().focused = false;
    open_quick(&mut h, "Insert A for Vox");
    type_text(&mut h, "plate");
    press(&mut h, Key::Enter);
    let insert = h.state().engine.session().tracks[0].mixer.inserts[0].clone().expect("Enter works without window focus, as typing does");
    assert_eq!(insert.plugin, plates[0].id);
}

/// The `rows` of the open menu that are drawn in bold; a screen reader hears of the same ones that another track uses them.
fn in_use<'a>(h: &Harness<SoundApp>, rows: &[&'a str]) -> Vec<&'a str> {
    let bold = egui::FontFamily::Name("bold".into());
    let mut found = rows.to_vec();
    found.retain(|label| {
        let row = h.get_by_role_and_label(Role::Button, label);
        let is_bold = h.output().shapes.iter().any(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == *label && row.rect().contains(t.visual_bounding_rect().center()) => {
                t.galley.job.sections[0].format.font_id.family == bold
            }
            _ => false,
        });
        assert_eq!(row.accesskit_node().description().as_deref(), is_bold.then_some("Used by another track"), "{label}");
        is_bold
    });
    found
}

/// A menu in which two tracks could be given one input or output unnoticed shows which ones other tracks have (#1920).
#[test]
fn a_path_another_track_uses_is_bold_in_the_io_menus() {
    let mut engine = soundcraft_engine::Engine::default();
    for (name, format, input, output) in [("Vox", "mono", "In 3", "Verb"), ("Drums", "stereo", "In 5-6", "main"), ("Keys", "mono", "In 1", "Delay")] {
        let track = engine.execute("track.new", &json!({"name": name, "format": format})).unwrap()["tracks"][0].clone();
        engine.execute("track.input", &json!({"tracks": [track], "input": input})).unwrap();
        engine.execute("track.output", &json!({"tracks": [track], "output": output})).unwrap();
    }
    // A MIDI track plays into its output only when it has an instrument of its own.
    for (name, output, plugin) in [("Pads", "Synth", Some("drum_synth")), ("Cues", "Click", None)] {
        let track = engine.execute("track.new", &json!({"name": name, "kind": "midi"})).unwrap()["tracks"][0].clone();
        engine.execute("track.output", &json!({"tracks": [track], "output": output})).unwrap();
        if let Some(plugin) = plugin {
            engine.execute("mix.instrument", &json!({"track": track, "plugin": plugin})).unwrap();
        }
    }
    let main = engine.session().outputs[0].name.clone();
    let mut h = harness(engine);

    open(&mut h, "Input for Keys");
    let inputs = ["no input", "In 1", "In 2", "In 3", "In 4", "In 5", "In 6", "In 7", "In 8", "Verb", "Delay"];
    assert_eq!(in_use(&h, &inputs), ["In 3", "In 5", "In 6"], "neither the track's own input nor a bus that no track reads");
    press(&mut h, Key::Escape);

    open(&mut h, "Output for Keys");
    assert_eq!(in_use(&h, &["no output"]), [""; 0]);
    for (submenu, rows, used) in
        [("Output", vec![main.as_str()], vec![main.as_str()]), ("Bus", vec!["Verb", "Delay", "Synth", "Click"], vec!["Verb", "Synth"])]
    {
        h.get_by_label(submenu).hover();
        h.run_steps(3);
        assert_eq!(in_use(&h, &rows), used);
    }
    type_text(&mut h, "e");
    assert_eq!(in_use(&h, &["Verb", "Delay"]), ["Verb"], "the search's rows, too");
}

/// A bus can have the name of a hardware input. They are two paths.
#[test]
fn a_used_input_and_a_bus_of_its_name_are_told_apart_in_the_input_menu() {
    let mut engine = soundcraft_engine::Engine::default();
    for name in ["Vox", "Drums", "Keys"] {
        engine.execute("track.new", &json!({"name": name, "format": "mono"})).unwrap();
    }
    engine.execute("track.input", &json!({"track": "Vox", "input": "In 3"})).unwrap();
    for name in ["In 3", "In 4"] {
        engine.execute("setup.io", &json!({"action": "create_bus", "name": name})).unwrap();
    }
    engine.execute("track.input", &json!({"track": "Drums", "input": "In 4"})).unwrap();
    let mut h = harness(engine);
    open(&mut h, "Input for Keys");
    let used = |h: &Harness<SoundApp>, label: &str| -> Vec<bool> {
        h.get_all_by_role_and_label(Role::Button, label).map(|row| row.accesskit_node().description().is_some()).collect()
    };
    // The input's row, then the bus's: Vox has the input In 3, Drums the bus In 4.
    let expected = (vec![true, false], vec![false, true]);
    assert_eq!((used(&h, "In 3"), used(&h, "In 4")), expected);
    type_text(&mut h, "In");
    assert_eq!((used(&h, "In 3"), used(&h, "In 4")), expected, "the search's rows, too");
}
