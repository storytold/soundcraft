//! #486: picking a plugin for an insert slot opens it straight away, as DAWs do, from the Mix
//! window's slots and the Edit window's Inserts column alike.

use egui::{Key, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_model::TrackId;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

fn harness(engine: soundcraft_engine::Engine, window: MainWindow) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(engine, None, Services::default());
    app.ui.window = window;
    app.run("view.edit_inserts_ae", json!({})).unwrap();
    app.run("track.height", json!({"tracks": ["Vox"], "height": "medium"})).unwrap();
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

fn vox() -> soundcraft_engine::Engine {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"name": "Vox"})).unwrap();
    engine
}

fn vox_id(h: &Harness<SoundApp>) -> TrackId {
    h.state().engine.session().tracks[0].id
}

/// Two built-in effects from one category, and the category's menu label.
fn two_effects() -> (String, &'static soundcraft_dsp::PluginInfo, &'static soundcraft_dsp::PluginInfo) {
    let first = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap();
    let other = soundcraft_dsp::plugins().iter().find(|p| p.category == first.category && p.id != first.id).unwrap();
    (format!("{:?}", first.category), first, other)
}

/// Opens `slot`'s quick menu (a right-click; a click on an empty slot opens the slot panel instead) and picks
/// `plugin` from its category.
fn pick(h: &mut Harness<SoundApp>, slot: &str, category: &str, plugin: &str) {
    h.get_by_label(slot).click_secondary();
    h.run_steps(3);
    h.get_by_label(category).hover();
    h.run_steps(3);
    h.get_by_label(plugin).click();
    h.run_steps(3);
}

fn inserted(h: &Harness<SoundApp>) -> Option<String> {
    h.state().engine.session().tracks[0].mixer.inserts[0].as_ref().map(|i| i.plugin.clone())
}

/// Choosing a plugin for an empty insert inserts it and opens its window.
#[test]
fn picking_a_plugin_for_an_empty_insert_opens_it() {
    let (category, plugin, _) = two_effects();
    let mut h = harness(vox(), MainWindow::Mix);
    pick(&mut h, "Insert A for Vox", &category, plugin.name);
    assert_eq!(inserted(&h).as_deref(), Some(plugin.id));
    let id = vox_id(&h);
    assert_eq!(h.state().ui.plugin_windows, vec![(id, 0)], "the new insert's window opened");
}

/// A plugin chosen in the slot panel an empty slot opens (search, Down, Enter) also opens its window.
#[test]
fn picking_from_the_slot_panel_opens_it_too() {
    let mut h = harness(vox(), MainWindow::Mix);
    h.get_by_label("Insert A for Vox").click();
    h.run_steps(3);
    assert!(h.state().ui.show_plugin_slot, "a click on an empty slot opens the slot panel");
    h.event(egui::Event::Text("reverb".into()));
    h.run_steps(2);
    h.key_press(Key::ArrowDown);
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(inserted(&h).is_some(), "Enter inserted a reverb");
    let id = vox_id(&h);
    assert_eq!(h.state().ui.plugin_windows, vec![(id, 0)]);
}

/// A window opened from the slot panel leaves the panel's search in sight, also when it takes the place of a window that
/// stood there before the panel opened.
#[test]
fn a_plugin_window_does_not_cover_the_slot_panel_it_was_picked_from() {
    for first_window_open in [false, true] {
        let mut engine = vox();
        let track = engine.session().tracks[0].id;
        engine.execute("mix.insert", &json!({"track": track.0, "slot": 0, "plugin": two_effects().1.id})).unwrap();
        let mut h = harness(engine, MainWindow::Mix);
        if first_window_open {
            h.get_by_label("Insert A for Vox").click();
            h.run_steps(3);
            assert_eq!(h.state().ui.plugin_windows, vec![(track, 0)]);
        }
        h.get_by_label("Insert B for Vox").click();
        h.run_steps(3);
        h.event(egui::Event::Text("reverb".into()));
        h.run_steps(2);
        let search = h.get_by_label("Search plugins and presets").rect();
        h.key_press(Key::ArrowDown);
        h.run_steps(2);
        h.key_press(Key::Enter);
        h.run_steps(4);
        assert_eq!(h.state().ui.plugin_windows, vec![(track, 1)]);
        let window = h.ctx.memory(|m| m.area_rect(egui::Id::unique(("plugin", track.0, 1usize)))).unwrap();
        assert!(!window.intersects(search), "{window:?} covers the search at {search:?}, a window open before: {first_window_open}");
        if first_window_open {
            // Back to the first plugin, whose window stood over the panel's place before the panel was there.
            h.get_by_label("Insert A for Vox").click();
            h.run_steps(5);
            assert_eq!(h.state().ui.plugin_windows, vec![(track, 0)]);
            let window = h.ctx.memory(|m| m.area_rect(egui::Id::unique(("plugin", track.0, 0usize)))).unwrap();
            assert!(!window.intersects(search), "{window:?} covers the search at {search:?} once it's back");
        }
    }
}

/// Replacing a filled insert inserts the new plugin and opens that plugin's window.
#[test]
fn replacing_a_filled_insert_opens_the_new_plugin() {
    let (category, first, second) = two_effects();
    let mut engine = vox();
    let track = engine.session().tracks[0].id;
    engine.execute("mix.insert", &json!({"track": track.0, "slot": 0, "plugin": first.id})).unwrap();
    let mut h = harness(engine, MainWindow::Mix);
    assert!(h.state().ui.plugin_windows.is_empty(), "nothing opens before a pick");
    pick(&mut h, "Insert A for Vox", &category, second.name);
    assert_eq!(inserted(&h).as_deref(), Some(second.id));
    assert_eq!(h.state().ui.plugin_windows, vec![(track, 0)]);
}

/// Choosing a plugin from the Edit window's insert column inserts it and opens its window.
#[test]
fn the_edit_windows_inserts_column_opens_it_too() {
    let (category, plugin, _) = two_effects();
    let mut h = harness(vox(), MainWindow::Edit);
    pick(&mut h, "Insert A for Vox", &category, plugin.name);
    assert_eq!(inserted(&h).as_deref(), Some(plugin.id));
    let id = vox_id(&h);
    assert_eq!(h.state().ui.plugin_windows, vec![(id, 0)]);
}

/// #1979: a filled insert with `first` in slot A, its first parameter moved off its default.
fn filled_with_a_tweak(first: &soundcraft_dsp::PluginInfo) -> (soundcraft_engine::Engine, String, f32) {
    let mut engine = vox();
    let track = engine.session().tracks[0].id;
    engine.execute("mix.insert", &json!({"track": track.0, "slot": 0, "plugin": first.id})).unwrap();
    let p = first.params.first().expect("a built-in effect with a parameter");
    let value = if p.default == p.max { p.min } else { p.max };
    engine.execute("mix.insert_param", &json!({"track": track.0, "slot": 0, "param": p.id, "value": value})).unwrap();
    (engine, p.id.to_string(), value)
}

/// #1979: clicking the dot of a filled insert opens the plugin list, not the plugin's window; the
/// plugin picked there replaces the old one, starting from its own defaults, and one undo brings
/// the old plugin back with its settings.
#[test]
fn the_dot_of_a_filled_insert_replaces_its_plugin_in_one_undo_step() {
    let (category, first, second) = two_effects();
    let (engine, param, tweaked) = filled_with_a_tweak(first);
    let mut h = harness(engine, MainWindow::Mix);
    let track = vox_id(&h);
    h.get_by_label("Replace Insert A for Vox").click();
    h.run_steps(3);
    assert!(h.state().ui.plugin_windows.is_empty(), "the dot opens the list, not the plugin's window");
    h.get_by_label(&category).hover();
    h.run_steps(3);
    h.get_by_label(second.name).click();
    h.run_steps(3);
    let ins = h.state().engine.session().tracks[0].mixer.inserts[0].clone().unwrap();
    assert_eq!(ins.plugin, second.id);
    let kept: Vec<&String> = ins.params.keys().filter(|k| !second.params.iter().any(|p| p.id == k.as_str())).collect();
    assert!(kept.is_empty(), "the old plugin's parameters are dropped, found {kept:?}");
    assert_eq!(h.state().ui.plugin_windows, vec![(track, 0)], "the new plugin opens, as any pick does");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    let back = h.state().engine.session().tracks[0].mixer.inserts[0].clone().unwrap();
    assert_eq!(back.plugin, first.id, "one undo brings the old plugin back");
    assert_eq!(back.params.get(&param).copied(), Some(tweaked), "with its own settings");
}

/// #1979: the dot is reachable by keyboard: focused, Enter opens the plugin list.
#[test]
fn enter_on_a_focused_dot_opens_the_plugin_list() {
    let (category, first, _) = two_effects();
    let (engine, _, _) = filled_with_a_tweak(first);
    let mut h = harness(engine, MainWindow::Mix);
    assert!(h.query_by_label(&category).is_none(), "no list before");
    h.get_by_label("Replace Insert A for Vox").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(h.query_by_label(&category).is_some(), "Enter opened the plugin list");
    assert!(h.state().ui.plugin_windows.is_empty());
}

/// #1979 review: only a plain click is the dot's own. Right-click on it opens the slot's menu and
/// Cmd/Ctrl-click bypasses, as anywhere else on the slot.
#[test]
fn right_and_command_clicks_on_the_dot_act_as_on_the_slot() {
    use egui::{Event, Modifiers, PointerButton};
    let (_, first, _) = two_effects();
    let (engine, _, _) = filled_with_a_tweak(first);
    let mut h = harness(engine, MainWindow::Mix);
    let at = h.get_by_label("Replace Insert A for Vox").rect().center();
    let press = |h: &mut Harness<SoundApp>, button: PointerButton, modifiers: Modifiers| {
        h.hover_at(at);
        h.event(Event::ModifiersChanged(modifiers));
        for pressed in [true, false] {
            h.event(Event::PointerButton { pos: at, button, pressed, modifiers });
        }
        h.event(Event::ModifiersChanged(Modifiers::NONE));
        h.run_steps(3);
    };
    let bypassed = |h: &Harness<SoundApp>| h.state().engine.session().tracks[0].mixer.inserts[0].as_ref().unwrap().bypass;

    press(&mut h, PointerButton::Secondary, Modifiers::NONE);
    assert!(h.query_by_label("no insert").is_some(), "right-click on the dot opens the slot's menu");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("no insert").is_none());

    let command = Modifiers { ctrl: !cfg!(target_os = "macos"), mac_cmd: cfg!(target_os = "macos"), command: true, ..Modifiers::NONE };
    press(&mut h, PointerButton::Primary, command);
    assert!(bypassed(&h), "Cmd/Ctrl-click on the dot bypasses the plugin");
    assert!(h.query_by_label("no insert").is_none(), "and opens no list");
    assert!(h.state().ui.plugin_windows.is_empty(), "nor the plugin's window");
}

/// #1979 review: the dot is reached as a keyboard user reaches it, by Tab from its slot, and
/// Space on it opens the plugin list.
#[test]
fn tab_from_the_slot_reaches_the_dot_and_space_opens_its_list() {
    let (category, first, _) = two_effects();
    let (engine, _, _) = filled_with_a_tweak(first);
    let mut h = harness(engine, MainWindow::Mix);
    h.get_by_label("Insert A for Vox").focus();
    h.run_steps(2);
    h.key_press(Key::Tab);
    h.run_steps(2);
    assert!(h.get_by_label("Replace Insert A for Vox").is_focused(), "Tab moves from the slot to its dot");
    h.key_press(Key::Space);
    h.run_steps(3);
    assert!(h.query_by_label(&category).is_some(), "Space opened the plugin list");
    assert!(h.state().ui.plugin_windows.is_empty(), "and not the plugin's window");
}

/// #1979 review: text typed in the dot's list stays there. Right-clicking the dot straight after
/// opens the slot's menu with an empty search, so Bypass and "no insert" are shown.
#[test]
fn a_search_typed_in_the_dot_list_does_not_carry_into_the_slot_menu() {
    use egui::{Event, Modifiers, PointerButton};
    let (_, first, _) = two_effects();
    let (engine, _, _) = filled_with_a_tweak(first);
    let mut h = harness(engine, MainWindow::Mix);
    let at = h.get_by_label("Replace Insert A for Vox").rect().center();
    h.get_by_label("Replace Insert A for Vox").click();
    h.run_steps(3);
    h.event(Event::Text(first.name[..3].to_lowercase()));
    h.run_steps(2);
    assert!(h.query_by_label("no insert").is_none(), "typing in the dot's list shows matches only");

    h.hover_at(at);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: at, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
    }
    h.run_steps(3);
    assert!(h.query_by_label("Bypass").is_some(), "the slot's menu opens with an empty search");
    assert!(h.query_by_label("no insert").is_some());
}

#[test]
fn picking_the_plugin_the_slot_holds_keeps_its_settings() {
    let (category, first, _) = two_effects();
    let (engine, param, tweaked) = filled_with_a_tweak(first);
    let mut h = harness(engine, MainWindow::Mix);
    let track = vox_id(&h);
    let revision = h.state().engine.revision;
    h.get_by_label("Replace Insert A for Vox").click();
    h.run_steps(3);
    h.get_by_label(&category).hover();
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Button, first.name).click();
    h.run_steps(3);
    let ins = h.state().engine.session().tracks[0].mixer.inserts[0].clone().unwrap();
    assert_eq!((ins.plugin.as_str(), ins.params.get(&param).copied()), (first.id, Some(tweaked)));
    assert_eq!(h.state().engine.revision, revision, "the document is untouched");
    assert_eq!(h.state().ui.plugin_windows, vec![(track, 0)]);
}

/// #2680: the CLAP and VST3 submenus of an insert menu open on hover, like the categories next
/// to them. Without a scan, each shows the in-process scan note and its Scan row; once another
/// test in this binary has filled the shared registry (the CLAP fixture), it shows vendor rows.
#[test]
fn the_hosted_format_submenus_open_on_hover() {
    // The registry is read twice (by the menu, then here): a scan in another test must not land between.
    let _hosts = crate::plugin_manager::stable_hosts();
    let effect_vendors = |list: Option<Vec<(String, bool)>>| -> Vec<String> {
        list.unwrap_or_default()
            .into_iter()
            .filter(|(_, instrument)| !instrument)
            .map(|(vendor, _)| if vendor.is_empty() { "Unknown vendor".to_string() } else { vendor })
            .collect()
    };
    let mut h = harness(vox(), MainWindow::Mix);
    // A right-click opens the quick menu (a click on an empty slot opens the slot panel instead).
    h.get_by_label("Insert A for Vox").click_secondary();
    h.run_steps(3);
    for (format, empty) in [("CLAP", "No CLAP plugins found"), ("VST3", "No VST3 plugins found")] {
        h.get_by_label(format).hover();
        h.run_steps(3);
        let vendors = match format {
            "CLAP" => effect_vendors(soundcraft_clap_host::cached().map(|l| l.into_iter().map(|d| (d.vendor, d.is_instrument)).collect())),
            _ => effect_vendors(soundcraft_vst3_host::cached().map(|l| l.into_iter().map(|d| (d.vendor, d.is_instrument)).collect())),
        };
        let scan = format!("Scan {format}");
        let shown = h.query_by_label(&scan).is_some()
            || h.query_by_label(empty).is_some()
            || h.query_by_label_contains("Scanning").is_some()
            || vendors.iter().any(|v| h.query_by_label(v).is_some());
        assert!(shown, "hovering {format} opens its submenu");
    }
}
