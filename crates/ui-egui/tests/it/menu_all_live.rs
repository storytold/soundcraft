//! Every entry of the menus does something: none is there for show. The windows that came last, each opened from its entry.

use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};
use soundcraft_ui_egui::{Services, SoundApp, menus};

fn harness(app: SoundApp) -> Harness<'static, SoundApp> {
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

fn demo() -> SoundApp {
    SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default())
}

fn choose(h: &mut Harness<'_, SoundApp>, path: &str) {
    let id = menus::command_for_path(path, &menus::ui_aliases()).unwrap_or_else(|| panic!("{path} has no command"));
    menus::invoke_menu(h.state_mut(), &id, path);
    h.run_steps(3);
}

#[test]
fn every_menu_entry_has_a_command() {
    fn walk(nodes: &[menus::MenuNode], dead: &mut Vec<String>) {
        for n in nodes {
            if n.children.is_empty() && menus::command_for_path(&n.path, &menus::ui_aliases()).is_none() {
                dead.push(n.path.clone());
            }
            walk(&n.children, dead);
        }
    }
    let mut dead = Vec::new();
    walk(&menus::tree(), &mut dead);
    assert!(dead.is_empty(), "{dead:?}");
}

#[test]
fn trim_and_downmix_changes_what_is_listened_to() {
    let mut app = demo();
    app.run("setup.main_format", json!({"format": "7.1.4"})).unwrap();
    let mut h = harness(app);
    choose(&mut h, "Window > Trim and Downmix");
    h.get_by_label("Lt/Rt").click();
    h.run_steps(2);
    let now = h.state_mut().run("setup.downmix", json!({})).unwrap();
    assert_eq!((&now["stereo"], &now["monitor"]), (&json!("lt_rt"), &json!("off")));
    let listen = h.get_all_by_label("5.1").next().unwrap();
    listen.click();
    h.run_steps(2);
    assert_eq!(h.state_mut().run("setup.downmix", json!({})).unwrap()["monitor"], "5.1");
}

#[test]
fn the_transcript_lists_finds_and_goes_to_the_words() {
    let mut app = demo();
    let clip = app
        .engine
        .session()
        .tracks
        .iter()
        .flat_map(|t| t.clips())
        .find(|c| matches!(c.content, soundcraft_model::ClipContent::Audio { .. }) && c.end() - c.start > 48_000)
        .unwrap();
    let (id, start) = (clip.id.0, clip.start);
    let phrases = json!([{"start": 0.1, "end": 0.4, "text": "Bonjour la nuit"}, {"start": 0.5, "end": 0.9, "text": "le vent se lève"}]);
    app.run("clip.transcript_place", json!({"clip": id, "phrases": phrases})).unwrap();
    let rate = app.engine.session().sample_rate.as_f64();
    let mut h = harness(app);
    choose(&mut h, "Window > Transcript");
    h.get_all_by_label("Bonjour la nuit").last().unwrap();
    h.get_by_label("Search the words").focus();
    h.get_by_label("Search the words").type_text("LÈVE");
    h.run_steps(3);
    // (the lane under the track shows them all)
    assert_eq!(h.query_all_by_label("Bonjour la nuit").count() + 1, h.query_all_by_label("le vent se lève").count());
    h.get_all_by_label("le vent se lève").last().unwrap().click();
    h.run_steps(3);
    assert_eq!(h.state().engine.transport.position, start + (0.5 * rate) as i64);
}

#[test]
fn the_dashboard_offers_the_recent_sessions_and_a_new_one() {
    let mut app = demo();
    app.ui.recent_sessions = vec!["/nowhere/Album/Titre.scraft".into()];
    let mut h = harness(app);
    choose(&mut h, "File > Dashboard...");
    h.get_by_label("Titre  —  Album  (missing)");
    h.get_by_label("New Session...").click();
    h.run_steps(3);
    assert!(!h.state().ui.show_dashboard && h.state().dialogs.open_name() == Some("new_session"));
}

#[test]
fn the_dashboard_closes_stays_away_at_startup_and_clears_its_list() {
    let mut app = demo();
    app.ui.recent_sessions = vec!["/nowhere/Album/Titre.scraft".into()];
    let mut h = harness(app);
    choose(&mut h, "File > Dashboard...");
    for on in [false, true] {
        h.get_by_label("Show at startup").click();
        h.run_steps(2);
        assert_eq!(h.state().ui.dashboard_at_start, on);
    }
    h.get_by_label("Clear Recent").click();
    h.run_steps(2);
    assert!(h.state().ui.recent_sessions.is_empty() && h.state().ui.show_dashboard);
    h.get_by_label("No Recent Sessions");
    // The cross and the button at the foot both close it, and so does Escape.
    for which in 0..3 {
        if which == 2 {
            h.key_press(egui::Key::Escape);
        } else {
            h.get_all_by_label("Close").nth(which).unwrap().click();
        }
        h.run_steps(3);
        assert!(!h.state().ui.show_dashboard, "{which}");
        choose(&mut h, "File > Dashboard...");
    }
}

#[test]
fn formats_can_be_left_out_of_the_track_width_menu() {
    let mut h = harness(demo());
    choose(&mut h, "Track > Change Track Width > Show / Hide...");
    h.get_by_label("Only Mono and Stereo").click();
    h.run_steps(2);
    let hidden = &h.state().ui.hidden_widths;
    assert!(hidden.iter().any(|f| f == "5.1") && !hidden.iter().any(|f| f == "Mono" || f == "Stereo" || f.starts_with("Show")), "{hidden:?}");
    h.get_by_label("Show All").click();
    h.run_steps(2);
    assert!(h.state().ui.hidden_widths.is_empty());
}

#[test]
fn the_machine_windows_arm_its_tracks() {
    let mut h = harness(demo());
    choose(&mut h, "Setup > Machine Track Arming Profiles...");
    h.get_by_label("127: any machine");
    choose(&mut h, "Window > Machine Track Arming");
    h.get_by_label("Arm track 3 of the machine").click();
    h.run_steps(2);
    let armed: Value = h.state_mut().run("ui.machine_arm", json!({})).unwrap();
    assert_eq!(armed["armed"], json!([3]));
}

#[test]
fn a_workspace_goes_behind_the_other_windows() {
    let mut h = harness(demo());
    choose(&mut h, "Window > Workspaces > Send to Back");
    assert!(h.state().ui.status.contains("No workspace is open"), "{}", h.state().ui.status);
    choose(&mut h, "Window > Workspaces > Bring to Front");
    choose(&mut h, "Track > Change Track Width > Show / Hide...");
    let layer = |name: &str| egui::LayerId::new(egui::Order::Middle, egui::Id::unique(name));
    let place = |h: &Harness<'_, SoundApp>, name: &str| h.ctx.memory(|m| m.layer_ids().position(|l| l == layer(name))).unwrap();
    h.ctx.move_to_top(layer("Workspace"));
    h.run_steps(2);
    assert!(place(&h, "Workspace") > place(&h, "Track Widths Shown"));
    choose(&mut h, "Window > Workspaces > Send to Back");
    assert!(place(&h, "Workspace") < place(&h, "Track Widths Shown"));
}

#[test]
fn the_ara_window_says_when_there_is_none_and_about_names_only_the_app() {
    let mut h = harness(demo());
    choose(&mut h, "Window > ARA Plugins");
    h.get_by_label("ARA Plug-ins");
    h.state_mut().ui.show_ara_plugins = false;
    h.state_mut().ui.show_about = true;
    h.run_steps(3);
    assert!(h.query_by_label_contains("Version ").is_some());
    assert!(h.query_by_label_contains("github").is_none() && h.query_by_label_contains("Contributors").is_none());
}

#[test]
fn the_control_surfaces_window_gives_keys_other_commands() {
    let mut h = harness(demo());
    choose(&mut h, "Setup > Control Surfaces...");
    h.get_by_label("Add").click();
    h.run_steps(2);
    assert_eq!(h.state().ui.surfaces.units.len(), 1);
    h.state_mut().run("ui.control_surfaces", json!({"keys": {"54": "options.click"}})).unwrap();
    h.run_steps(2);
    h.get_by_label("Options › Click").click();
    h.run_steps(2);
    h.get_by_label("Command for F1");
    h.get_by_label("Clear All Solos").scroll_to_me();
    h.run_steps(2);
    h.get_by_label("Clear All Solos").click();
    h.run_steps(2);
    assert_eq!(h.state().ui.surfaces.keys.get(&54).map(String::as_str), Some("mix.clear_solos"));
    h.get_by_label("Remove F1").click();
    h.run_steps(2);
    assert!(h.state().ui.surfaces.keys.is_empty());
}

#[test]
fn every_menu_item_that_promises_a_window_shows_something() {
    fn leaves(nodes: &[menus::MenuNode], out: &mut Vec<String>) {
        for n in nodes {
            if n.children.is_empty() {
                out.push(n.path.clone());
            }
            leaves(&n.children, out);
        }
    }
    let mut paths = Vec::new();
    leaves(&menus::tree(), &mut paths);
    let mut nothing = Vec::new();
    for path in paths.iter().filter(|p| p.ends_with("...") || p.ends_with('…')) {
        let mut app = demo();
        let Some(id) = menus::command_for_path(path, &menus::ui_aliases()) else {
            nothing.push(format!("{path}: no command"));
            continue;
        };
        if !menus::item_state(&app, path, Some(&id)).0 {
            continue;
        }
        app.run("edit.select_none", json!({})).ok();
        let clip = app.engine.session().track_by_name("Kick").unwrap().clips()[0].id;
        app.run("edit.select", json!({"clips": [clip.0]})).unwrap();
        let mut h = harness(app);
        let look = |h: &egui_kittest::Harness<'_, SoundApp>| h.query_all(egui_kittest::kittest::By::new()).count();
        let before = (look(&h), h.state().ui.status.clone());
        menus::invoke_menu(h.state_mut(), &id, path);
        h.run_steps(3);
        if (look(&h), h.state().ui.status.clone()) == before {
            nothing.push(format!("{path}: {id}"));
        }
    }
    assert!(nothing.is_empty(), "{nothing:#?}");
}

#[test]
fn peripherals_has_a_tab_for_each_kind() {
    let mut h = harness(demo());
    choose(&mut h, "Setup > Peripherals...");
    h.get_by_label("Detect");
    for (tab, holds) in [("Synchronization", "MIDI Beat Clock"), ("Machine Control", "Device number"), ("MIDI Studio", "No MIDI input")] {
        h.get_by_label(tab).click();
        h.run_steps(2);
        h.get_by_label(holds);
    }
}

#[test]
fn a_key_change_is_chosen_in_its_window() {
    let mut h = harness(demo());
    let had = h.state().engine.session().key_signatures.len();
    choose(&mut h, "Event > Add Key Change...");
    assert_eq!(h.state().engine.session().key_signatures.len(), had, "nothing is written before OK");
    h.get_by_label("OK").click();
    h.run_steps(3);
    assert_eq!(h.state().engine.session().key_signatures.last().map(|k| k.1.as_str()), Some("C major"));
}

#[test]
fn the_bar_at_the_cursor_is_renumbered_in_its_window() {
    let mut h = harness(demo());
    let first = |h: &Harness<'_, SoundApp>| h.state().engine.session().tempo.first_bar();
    h.state_mut().run("edit.select", json!({"start": "bars_beats:3|1|000", "end": "bars_beats:3|1|000"})).unwrap();
    choose(&mut h, "Event > Renumber Bars...");
    assert_eq!(first(&h), 1, "nothing is written before OK");
    h.get_by_label("OK").click();
    h.run_steps(3);
    assert_eq!(first(&h), -1, "bar 3 is bar 1");
}
