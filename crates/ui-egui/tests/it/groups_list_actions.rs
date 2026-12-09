//! #2231: the Groups list's New Group button, a track name's Group… and a group's right-click
//! actions.

use egui::accesskit::Role;
use egui::{Event, Modifiers, PointerButton, Pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::dialogs::Dialog;
use soundcraft_ui_egui::{Services, SoundApp};

fn harness(app: SoundApp) -> Harness<'static, SoundApp> {
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1400.0, 900.0))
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

/// A session of `n` tracks named T01, T02…, with T02 and T04 in the group "Pair".
fn session(n: usize) -> SoundApp {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    for i in 1..=n {
        app.run("track.new", json!({"name": format!("T{i:02}")})).unwrap();
    }
    app.run("track.group", json!({"tracks": ["T02", "T04"], "name": "Pair"})).unwrap();
    app.engine.session_mut().edit.selected_tracks.clear();
    app
}

fn right_click(h: &mut Harness<'_, SoundApp>, at: Pos2) {
    h.hover_at(at);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: at, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
    }
    h.run_steps(3);
}

fn group_menu(h: &mut Harness<'_, SoundApp>) {
    let at = h.get_by_role_and_label(Role::CheckBox, "Pair").rect().center();
    right_click(h, at);
}

fn id(h: &Harness<'_, SoundApp>, name: &str) -> u64 {
    h.state().engine.session().tracks.iter().find(|t| t.name == name).unwrap().id.0
}

/// The tracks the open Create Group dialog has ticked, or None when it isn't open.
fn create_group_members(app: &SoundApp) -> Option<Vec<u64>> {
    match &app.dialogs.open {
        Some(Dialog::Group { id: None, members, .. }) => Some(members.iter().filter(|m| m.2).map(|m| m.0).collect()),
        _ => None,
    }
}

#[test]
fn group_in_the_track_menu_opens_the_dialog_instead_of_making_a_group() {
    let mut h = harness(session(5));
    let row = h.state().edit_layout.rows.iter().find(|(t, _)| *t == id(&h, "T03")).unwrap().1;
    right_click(&mut h, egui::pos2(row[0] + 60.0, row[1] + 10.0));
    h.get_by_label("Group...").click();
    h.run_steps(3);
    assert_eq!(h.state().engine.session().groups.len(), 1, "no group is made until the dialog's OK");
    assert_eq!(create_group_members(h.state()), Some(vec![id(&h, "T03")]), "the clicked track is in it");
}

#[test]
fn new_group_button_opens_the_dialog_with_the_selection_and_takes_the_focus_back() {
    let mut h = harness(session(5));
    let selected = vec![id(&h, "T01"), id(&h, "T03")];
    h.state_mut().run("edit.select", json!({"tracks": selected, "exact": true})).unwrap();
    h.run_steps(2);
    let button = h.get_by_label_contains("New Group");
    button.focus();
    h.run_steps(1);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(create_group_members(h.state()), Some(selected));
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    assert!(h.state().dialogs.open.is_none());
    assert_eq!(h.state().engine.session().groups.len(), 1, "Cancel makes no group");
    assert!(h.get_by_label_contains("New Group").is_focused(), "the focus is back on the button");
}

#[test]
fn duplicate_makes_a_copy_and_opens_it_for_changes() {
    let mut h = harness(session(5));
    group_menu(&mut h);
    h.get_by_label("Duplicate…").click();
    h.run_steps(3);
    let s = h.state().engine.session();
    assert_eq!(s.groups.len(), 2);
    let (a, b) = (&s.groups[0], &s.groups[1]);
    assert_eq!(a.members, b.members);
    assert_ne!(a.letter, b.letter);
    assert!(matches!(&h.state().dialogs.open, Some(Dialog::Group { id: Some(g), .. }) if *g == b.id), "Modify Group opens on the copy");
}

#[test]
fn hide_show_only_and_show_all_change_which_tracks_are_shown() {
    let mut h = harness(session(5));
    let hidden = |h: &Harness<'_, SoundApp>| -> Vec<String> {
        h.state().engine.session().tracks.iter().filter(|t| t.hidden).map(|t| t.name.clone()).collect()
    };
    group_menu(&mut h);
    assert!(h.get_by_label("Show All Tracks").accesskit_node().is_disabled(), "no track is hidden yet");
    h.get_by_label("Hide Tracks in Group").click();
    h.run_steps(3);
    assert_eq!(hidden(&h), ["T02", "T04"]);

    group_menu(&mut h);
    assert!(h.get_by_label("Hide Tracks in Group").accesskit_node().is_disabled(), "they are hidden already");
    h.get_by_label("Show Only Tracks in Group").click();
    h.run_steps(3);
    assert_eq!(hidden(&h), ["T01", "T03", "T05"]);

    group_menu(&mut h);
    assert!(h.get_by_label("Show Only Tracks in Group").accesskit_node().is_disabled(), "only the group's tracks are shown already");
    h.get_by_label("Show All Tracks").click();
    h.run_steps(3);
    assert!(hidden(&h).is_empty());
}

#[test]
fn choosing_a_track_in_the_tracks_submenu_scrolls_to_it() {
    let mut app = session(30);
    app.run("track.group", json!({"tracks": ["T28"], "name": "Far"})).unwrap();
    let mut h = harness(app);
    assert_eq!(h.state().edit_layout.scroll_y, 0.0);
    let at = h.get_by_role_and_label(Role::CheckBox, "Far").rect().center();
    right_click(&mut h, at);
    h.get_by_label("Tracks").click();
    h.run_steps(3);
    // The Tracks list has a T28 row too; the submenu's item is the one furthest right.
    let item = h.get_all_by_role_and_label(Role::Button, "T28").max_by(|a, b| a.rect().min.x.total_cmp(&b.rect().min.x)).unwrap();
    item.click();
    h.run_steps(4);
    assert!(h.state().edit_layout.scroll_y > 0.0, "the Edit window scrolled down to T28");
}
