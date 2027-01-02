//! Window › Search, the shared command palette: it opens by its key, names itself and its rows, runs the row Enter
//! picks, and takes two Escapes to close once a query is typed (the first clears it).

use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{Harness, kittest::NodeT, kittest::Queryable};
use soundcraft_ui_egui::{Services, SoundApp};

type AppHarness = Harness<'static, SoundApp>;

fn harness() -> AppHarness {
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    // Cmd+Ctrl+S is Search's key on macOS only; off macOS Ctrl+S saves.
    h.ctx.set_os(egui::os::OperatingSystem::Mac);
    h.run_steps(5);
    h
}

fn press(h: &mut AppHarness, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(3);
}

/// The palette's rows by name. Other lists in the window (the clip list) have options too, so the search starts at
/// the Search dialog.
fn palette_rows(h: &AppHarness) -> Vec<String> {
    h.get_by_role_and_label(Role::Dialog, "Search").query_all_by_role(Role::ListBoxOption).filter_map(|n| n.accesskit_node().label()).collect()
}

fn open_by_key(h: &mut AppHarness) {
    press(h, Modifiers { ctrl: true, mac_cmd: true, command: true, ..Modifiers::NONE }, Key::S);
    assert!(h.state().ui.show_search, "Cmd+Ctrl+S opens Search");
    assert!(h.ctx.text_edit_focused(), "the search field has the keyboard");
}

#[test]
fn search_opens_by_key_and_enter_runs_the_chosen_command() {
    let mut h = harness();
    open_by_key(&mut h);
    assert!(h.query_by_role_and_label(Role::Dialog, "Search").is_some(), "the palette is a dialog named Search");

    h.event(Event::Text("Memory Locations".into()));
    h.run_steps(3);
    let rows = palette_rows(&h);
    assert!(rows.iter().any(|name| name.starts_with("Memory Locations")), "a row is named by its label: {rows:?}");

    let shown = h.state().ui.show_memory_locations;
    press(&mut h, Modifiers::NONE, Key::Enter);
    assert!(!h.state().ui.show_search, "picking a row closes the palette");
    assert_ne!(h.state().ui.show_memory_locations, shown, "Enter ran Window › Memory Locations");
}

#[test]
fn escape_clears_the_query_and_then_closes_search() {
    let mut h = harness();
    open_by_key(&mut h);
    h.event(Event::Text("zoom".into()));
    h.run_steps(3);
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(h.state().ui.show_search, "the first Escape clears the query");
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert!(!h.state().ui.show_search, "Escape on an empty query closes Search");
    assert!(!h.ctx.text_edit_focused(), "the focus leaves the search field");
}

#[test]
fn picking_window_search_in_the_palette_still_closes_it() {
    let mut h = harness();
    open_by_key(&mut h);
    h.event(Event::Text("Pro Tools Search".into()));
    h.run_steps(3);
    let rows = palette_rows(&h);
    assert!(rows.first().is_some_and(|name| name.starts_with("Search")), "Window › Search is the first row: {rows:?}");
    press(&mut h, Modifiers::NONE, Key::Enter);
    assert!(!h.state().ui.show_search, "picking Window › Search closes the palette, not toggles it back on");
}

/// Search opens the Insert Plugin panel. It needs no slot: it then inserts on the selected track's first free one.
#[test]
fn search_opens_the_insert_plugin_panel() {
    let mut h = harness();
    open_by_key(&mut h);
    h.event(Event::Text("Insert Plugin".into()));
    h.run_steps(3);
    let rows = palette_rows(&h);
    assert_eq!(rows.iter().filter(|name| name.starts_with("Insert Plugin")).count(), 1, "one row, the one that works: {rows:?}");
    press(&mut h, Modifiers::NONE, Key::Enter);
    assert!(h.state().ui.show_plugin_slot, "no row opened the panel: {rows:?}");
}
