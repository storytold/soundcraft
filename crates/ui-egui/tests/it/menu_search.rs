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

/// Builds and installs the CLAP fixture once, so these tests have a known hosted instrument and
/// hosted effects whatever the machine has installed. The shared installer holds the same scan lock
/// as the other tests that publish host scan lists.
fn install_clap_fixture() {
    crate::track_preset_state::install_clap_fixture();
}

/// A row as the plugin search draws it: label, plugin id and whether it is an instrument row.
struct Row {
    id: String,
    label: String,
    instrument: bool,
}

/// The rows an insert menu's search shows for `query` on a track that hosts an instrument, computed from the same caches so the test can move
/// to a row that actually exists instead of assuming that only built-ins are installed.
fn search_rows(query: &str) -> Vec<Row> {
    let mut rows = Vec::new();
    collect_rows(true, query, &mut rows);
    collect_rows(false, query, &mut rows);
    rows
}

/// A name as a list of both kinds shows it: an instrument says that it is one.
fn marked(name: &str, instrument: bool) -> String {
    if instrument { format!("{name} — Instrument") } else { name.to_string() }
}

fn collect_rows(instruments: bool, query: &str, rows: &mut Vec<Row>) {
    let mut built: Vec<&soundcraft_dsp::PluginInfo> =
        soundcraft_dsp::plugins().iter().copied().filter(|p| p.is_instrument == instruments && p.name.to_lowercase().contains(query)).collect();
    built.sort_by_key(|p| p.name.to_lowercase());
    rows.extend(built.iter().map(|p| Row { id: p.id.to_string(), label: marked(p.name, instruments), instrument: instruments }));

    let mut hosted: Vec<(String, String, String, &str)> = Vec::new();
    for d in soundcraft_clap_host::cached().into_iter().flatten().filter(|d| d.is_instrument == instruments) {
        hosted.push((d.id, d.name, d.vendor, "CLAP"));
    }
    for d in soundcraft_vst3_host::cached().into_iter().flatten().filter(|d| d.is_instrument == instruments) {
        hosted.push((d.id, d.name, d.vendor, "VST3"));
    }
    for d in soundcraft_au_host::scan().into_iter().filter(|d| d.is_instrument == instruments) {
        hosted.push((d.id, d.name, d.vendor, "AU"));
    }
    hosted.retain(|(_, name, vendor, _)| name.to_lowercase().contains(query) || vendor.to_lowercase().contains(query));
    hosted.sort_by_cached_key(|(_, name, _, format)| (name.to_lowercase(), *format));
    rows.extend(hosted.into_iter().map(|(id, name, vendor, format)| {
        let name = marked(&name, instruments);
        let label = if vendor.is_empty() { format!("{name} ({format})") } else { format!("{name} — {vendor} ({format})") };
        Row { id, label, instrument: instruments }
    }));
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

    // Not one of the boxes over the Tracks and Groups lists.
    h.get_all_by_role(Role::TextInput).find(|n| !n.accesskit_node().label().is_some_and(|l| l.starts_with("Find "))).unwrap().click();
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
    // right-click opens the picker, as on a used insert. The slot's name starts with the instrument it holds.
    h.get_by_label_contains("Instrument for Keys").click_secondary();
    h.run_steps(3);
    type_text(&mut h, "drum");
    press(&mut h, Key::Enter);
    let instrument = h.state().engine.session().tracks[0].instrument.clone().unwrap();
    assert_eq!(instrument.plugin, drums[0].id);
    assert!(h.query_by_label(drums[0].name).is_none(), "picking closes the menu");
}

/// On an instrument track an insert menu's search lists instruments and effects in one list: the
/// arrow keys move across both kinds and a single Enter picks exactly the highlighted row — not one
/// plugin of each kind (#372). The fixture vendor query guarantees a hosted instrument and hosted
/// effects, and the rows actually exposed by the scan caches decide how far Down moves.
#[test]
fn an_insert_search_on_an_instrument_track_picks_one_row() {
    install_clap_fixture();
    let query = "soundcraft tests";
    let rows = search_rows(query);
    let hosted_instrument = rows.iter().position(|r| r.id == "clap:org.soundcraft.test.synth").expect("the fixture instrument is a row");
    let first_effect = rows.iter().position(|r| !r.instrument).expect("the query matches fixture effects");
    assert!(hosted_instrument < first_effect, "the hosted instrument row comes before the effects");
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap();
    let mut h = harness(engine);
    open_quick(&mut h, "Insert A for Keys");
    type_text(&mut h, query);
    assert!(h.query_by_label(&rows[hosted_instrument].label).is_some(), "the hosted instrument row is drawn");
    assert!(h.query_by_label(&rows[first_effect].label).is_some(), "the first effect row is drawn");
    for _ in 0..first_effect {
        press(&mut h, Key::ArrowDown);
    }
    press(&mut h, Key::Enter);
    let track = &h.state().engine.session().tracks[0];
    assert_eq!(
        track.mixer.inserts[0].as_ref().map(|i| i.plugin.as_str()),
        Some(rows[first_effect].id.as_str()),
        "the first effect row was highlighted"
    );
    assert_eq!(track.instrument.as_ref().map(|i| i.plugin.as_str()), Some("subtractive_synth"), "one Enter picks one plugin only");
}

/// A favorite leads even a mixed instrument-and-effect search, as the single-kind search does (#372).
#[test]
fn a_favorite_effect_leads_a_mixed_insert_search() {
    install_clap_fixture();
    let gain = "clap:org.soundcraft.test.gain";
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap();
    engine.execute("plugins.set_favorite", &json!({"plugin": gain, "value": true})).unwrap();
    let mut h = harness(engine);
    open_quick(&mut h, "Insert A for Keys");
    type_text(&mut h, "soundcraft tests");
    press(&mut h, Key::Enter);
    let track = &h.state().engine.session().tracks[0];
    assert_eq!(track.mixer.inserts[0].as_ref().map(|i| i.plugin.as_str()), Some(gain));
    assert_eq!(track.instrument.as_ref().map(|i| i.plugin.as_str()), Some("subtractive_synth"));
}

/// When a query matches instruments only, the empty effect side does not reset the highlight, so
/// arrows still move the pick through the instrument rows. The two matching rows come from the
/// controlled fixture instruments, whose shared token no fixture effect has.
#[test]
fn a_search_with_no_effect_matches_still_moves_the_highlight() {
    install_clap_fixture();
    let query = "menu search isolation";
    let rows = search_rows(query);
    assert!(rows.len() >= 2, "the test needs two instrument rows");
    for id in ["clap:org.soundcraft.test.menu_isolation_a", "clap:org.soundcraft.test.menu_isolation_b"] {
        assert!(rows.iter().any(|r| r.id == id), "the controlled fixture instrument {id} is a row");
    }
    assert!(rows.iter().all(|r| r.instrument), "the query must not match any effect rows: {:?}", rows.iter().map(|r| &r.label).collect::<Vec<_>>());
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap();
    let mut h = harness(engine);
    open_quick(&mut h, "Insert A for Keys");
    type_text(&mut h, query);
    assert!(h.query_by_label(&rows[0].label).is_some(), "the first instrument row is drawn");
    assert!(h.query_by_label(&rows[1].label).is_some(), "the second instrument row is drawn");
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::Enter);
    let track = &h.state().engine.session().tracks[0];
    assert_eq!(track.instrument.as_ref().map(|i| i.plugin.as_str()), Some(rows[1].id.as_str()));
    assert!(track.mixer.inserts[0].is_none());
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

/// The output menu's search finds the main output and "no output", not just buses.
#[test]
fn output_menu_searches_main_and_no_output() {
    let mut h = harness(vox());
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

/// The output menu's "new bus..." choice is the explicit creation opt-in: it makes the bus and
/// routes the track through it. Without `create_bus: true` the engine refuses that unknown name.
#[test]
fn the_output_menus_new_bus_choice_creates_and_routes_the_bus() {
    let mut h = harness(vox());
    open(&mut h, "Output for Vox");
    h.get_by_label("new bus...").click();
    h.run_steps(3);

    let session = &h.state().engine.session();
    assert_eq!(session.busses.len(), 1, "the explicit choice made one bus");
    assert_eq!(session.tracks[0].mixer.output, Route::Bus(session.busses[0].id), "the track routes through it");
    assert!(h.query_by_label("new bus...").is_none(), "picking closes the menu");
}

/// "new bus..." never picks a name an I/O-setup output path already has: it would route the track
/// to that hardware path instead of making a bus.
#[test]
fn the_new_bus_choice_skips_names_of_output_paths() {
    let mut engine = vox();
    engine.session_mut().outputs.push(soundcraft_model::OutputPath {
        name: "bus 1".into(),
        first_channel: 2,
        format: soundcraft_model::ChannelFormat::Stereo,
    });
    let mut h = harness(engine);
    open(&mut h, "Output for Vox");
    h.get_by_label("new bus...").click();
    h.run_steps(3);

    let session = &h.state().engine.session();
    assert_eq!(session.busses.len(), 1, "a bus was made");
    assert_eq!(session.busses[0].name, "Bus 2");
    assert_eq!(session.tracks[0].mixer.output, Route::Bus(session.busses[0].id));
}

#[test]
fn offline_input_menu_can_assign_a_numbered_input() {
    let mut h = harness(vox());
    open(&mut h, "Input for Vox");
    type_text(&mut h, "in 3");
    press(&mut h, Key::Enter);
    assert_eq!(h.state().engine.session().tracks[0].mixer.input, Route::Hardware("In 3".into()));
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

/// The Output menu's Track submenu lists the Aux Inputs that can take the track and routes the
/// output into the picked one's input through a bus named after it.
#[test]
fn the_output_menu_routes_into_an_aux_input_through_its_track_submenu() {
    let mut engine = vox();
    engine.execute("track.new", &json!({"name": "Verb", "kind": "aux"})).unwrap();
    engine.execute("track.new", &json!({"name": "Hw", "kind": "aux"})).unwrap();
    let hw = engine.session().track_by_name("Hw").unwrap().id.0;
    engine.execute("track.input", &json!({"tracks": [hw], "input": "In 3-4"})).unwrap();
    let verb = engine.session().track_by_name("Verb").unwrap().id.0;
    engine.execute("track.input", &json!({"tracks": [verb], "input": "none"})).unwrap();
    let mut h = harness(engine);
    open(&mut h, "Output for Vox");
    let (hw_before, verb_before) = (h.query_all_by_label("Hw").count(), h.query_all_by_label("Verb").count());
    let track_at = h.get_all_by_label("Track").last().expect("the Track submenu").rect().center();
    h.get_all_by_label("Track").last().expect("the Track submenu").hover();
    h.run_steps(3);
    assert_eq!(h.query_all_by_label("Hw").count(), hw_before, "an Aux Input on a hardware input is not offered");
    assert_eq!(h.query_all_by_label("Verb").count(), verb_before + 1, "the submenu lists Verb");
    // The submenu's row is the "Verb" button nearest the Track entry (strips have their own).
    let row = h
        .get_all_by_role_and_label(Role::Button, "Verb")
        .min_by(|a, b| a.rect().center().distance(track_at).total_cmp(&b.rect().center().distance(track_at)))
        .expect("a Verb row");
    row.click();
    h.run_steps(3);
    let s = h.state().engine.session();
    let bus = s.bus_by_name("Verb").expect("a bus named after the destination").id;
    assert_eq!(s.track_by_name("Verb").unwrap().mixer.input, Route::Bus(bus));
    assert_eq!(s.track_by_name("Vox").unwrap().mixer.output, Route::Bus(bus));
}

/// Typing in the Output menu's search finds a track the output can go into, as "Track: name", and
/// Enter routes into it through a bus; a track that cannot take the output is not found.
#[test]
fn the_output_search_finds_a_track_to_route_into() {
    let mut engine = vox();
    engine.execute("track.new", &json!({"name": "Verb", "kind": "aux"})).unwrap();
    // The refused one's name matches the query too, so only its eligibility keeps it out of the list.
    engine.execute("track.new", &json!({"name": "Verb Hw", "kind": "aux"})).unwrap();
    let hw = engine.session().track_by_name("Verb Hw").unwrap().id.0;
    engine.execute("track.input", &json!({"tracks": [hw], "input": "In 3-4"})).unwrap();
    let verb = engine.session().track_by_name("Verb").unwrap().id.0;
    engine.execute("track.input", &json!({"tracks": [verb], "input": "none"})).unwrap();
    let mut h = harness(engine);
    open(&mut h, "Output for Vox");
    type_text(&mut h, "v");
    assert_eq!(h.query_all_by_label("Track: Verb Hw").count(), 0, "a track on a hardware input is not offered");
    assert_eq!(h.query_all_by_label("Track: Verb").count(), 1, "the typing list has the track");
    press(&mut h, Key::Enter);
    let s = h.state().engine.session();
    let bus = s.bus_by_name("Verb").expect("a bus named after the destination").id;
    assert_eq!(s.track_by_name("Verb").unwrap().mixer.input, Route::Bus(bus));
    assert_eq!(s.track_by_name("Vox").unwrap().mixer.output, Route::Bus(bus));
}

/// #4024: a Master fader's output can't go to a track, so its Output menu has no Track submenu and its search finds none.
#[test]
fn a_master_faders_output_menu_offers_no_tracks() {
    let mut engine = vox();
    engine.execute("track.new", &json!({"name": "Verb", "kind": "aux"})).unwrap();
    engine.execute("track.new", &json!({"name": "Mix", "kind": "master"})).unwrap();
    let verb = engine.session().track_by_name("Verb").unwrap().id.0;
    engine.execute("track.input", &json!({"tracks": [verb], "input": "none"})).unwrap();
    let mut h = harness(engine);
    // The app has a Track menu of its own.
    let closed = h.query_all_by_label("Track").count();
    for (strip, more) in [("Vox", 1), ("Mix", 0)] {
        open(&mut h, &format!("Output for {strip}"));
        assert!(h.query_by_label("no output").is_some(), "the menu of {strip} is open");
        assert_eq!(h.query_all_by_label("Track").count(), closed + more, "{strip}");
        type_text(&mut h, "v");
        assert_eq!(h.query_all_by_label("Track: Verb").count(), more, "{strip}");
        for _ in 0..2 {
            press(&mut h, Key::Escape);
        }
        assert!(h.query_by_label("no output").is_none(), "the menu of {strip} is closed");
    }
}

/// A bus may be named like a numbered input. The hardware row and the bus row of the Input menu each pick their own path,
/// by click and from the search field.
#[test]
fn a_hardware_input_row_is_not_taken_by_a_bus_of_the_same_name() {
    let mut engine = vox();
    engine.execute("setup.io", &json!({"action": "create_bus", "name": "In 4"})).unwrap();
    let bus = Route::Bus(engine.session().bus_by_name("In 4").unwrap().id);
    let hardware = Route::Hardware("In 4".into());
    let mut h = harness(engine);
    let input = |h: &Harness<SoundApp>| h.state().engine.session().track_by_name("Vox").unwrap().mixer.input.clone();
    // The hardware row is above the bus row.
    for (nth, expected) in [(0, &hardware), (1, &bus)] {
        open(&mut h, "Input for Vox");
        let mut rows: Vec<_> = h.get_all_by_role_and_label(Role::Button, "In 4").collect();
        rows.sort_by(|a, b| a.rect().top().total_cmp(&b.rect().top()));
        rows.get(nth).expect("a hardware row and a bus row").click();
        h.run_steps(3);
        assert_eq!(&input(&h), expected, "clicked row {nth}");
    }
    open(&mut h, "Input for Vox");
    type_text(&mut h, "In 4");
    press(&mut h, Key::Enter);
    assert_eq!(input(&h), hardware, "the first match is the hardware input");
}

/// The MIDI input menu lists no busses, so a bus named like a device and channel does not take its rows.
#[test]
fn a_midi_channel_row_is_not_taken_by_a_bus_of_the_same_name() {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"name": "Synth", "kind": "instrument"})).unwrap();
    engine.execute("setup.io", &json!({"action": "create_bus", "name": "MIDI:2:*"})).unwrap();
    let mut h = harness(engine);
    open(&mut h, "Input for Synth");
    h.get_by_role_and_label(Role::Button, " 2").click();
    h.run_steps(3);
    assert_eq!(h.state().engine.session().track_by_name("Synth").unwrap().mixer.input, Route::Hardware("MIDI:2:*".into()));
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
        engine.execute("track.output", &json!({"tracks": [track], "output": output, "create_bus": true})).unwrap();
    }
    // A MIDI track plays into its output only when it has an instrument of its own.
    for (name, output, plugin) in [("Pads", "Synth", Some("drum_synth")), ("Cues", "Click", None)] {
        let track = engine.execute("track.new", &json!({"name": name, "kind": "midi"})).unwrap()["tracks"][0].clone();
        engine.execute("track.output", &json!({"tracks": [track], "output": output, "create_bus": true})).unwrap();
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
