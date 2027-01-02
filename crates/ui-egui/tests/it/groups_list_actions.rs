//! #2231: the Groups list's New Group button, a track name's Group… and a group's right-click
//! actions.

use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, Shape, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::dialogs::Dialog;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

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
fn duplicate_opens_the_dialog_and_makes_the_copy_only_on_ok() {
    let mut app = session(5);
    let attributes: Vec<String> = vec!["mute".into(), "pan".into()];
    app.engine.session_mut().groups[0].attributes = attributes.clone();
    let mut h = harness(app);
    group_menu(&mut h);
    h.get_by_label("Duplicate…").click();
    h.run_steps(3);
    assert_eq!(h.state().engine.session().groups.len(), 1, "nothing is made before OK");
    let pair = vec![id(&h, "T02"), id(&h, "T04")];
    assert_eq!(create_group_members(h.state()), Some(pair.clone()), "filled in from the group");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert_eq!(h.state().engine.session().groups.len(), 1, "Escape leaves nothing behind");

    group_menu(&mut h);
    h.get_by_label("Duplicate…").click();
    h.run_steps(3);
    // Change every value the dialog shows: the name, the tracks and the Mix link.
    h.get_by_role_and_label(Role::TextInput, "Name").click();
    h.run_steps(1);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.get_by_role_and_label(Role::TextInput, "Name").type_text("Backing");
    h.run_steps(2);
    for track in ["T04", "T05"] {
        h.get_by_role_and_label(Role::CheckBox, track).click();
        h.run_steps(2);
    }
    h.get_by_role_and_label(Role::CheckBox, "Mix group").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "OK").click();
    h.run_steps(3);
    let s = h.state().engine.session();
    assert_eq!(s.groups.len(), 2);
    let (a, b) = (&s.groups[0], &s.groups[1]);
    assert_eq!(b.name, "Backing", "the name typed in the dialog");
    assert_eq!(b.members.iter().map(|m| m.0).collect::<Vec<_>>(), vec![pair[0], id(&h, "T05")], "the tracks ticked in the dialog");
    assert!(b.edit && !b.mix, "the links set in the dialog");
    assert_eq!(b.attributes, attributes, "the copy links the same controls");
    assert_ne!(a.letter, b.letter);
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

/// The centre of a Mix strip's name plate, under the strip's fader, when it is drawn. The Tracks list's rows, which
/// show the same names, are left of it.
fn plate(h: &Harness<'_, SoundApp>, name: &str) -> Option<Pos2> {
    let fader = h.query_by_label(&format!("{name} level"))?.rect();
    h.output().shapes.iter().find_map(|shape| match &shape.shape {
        Shape::Text(text) if text.galley.job.text == name && text.pos.y > fader.max.y && text.pos.x > fader.min.x => {
            Some(text.pos + text.galley.size() / 2.0)
        }
        _ => None,
    })
}

#[test]
fn choosing_a_hidden_track_in_the_tracks_submenu_shows_it_and_scrolls_to_it() {
    let mut app = session(30);
    app.run("track.group", json!({"tracks": ["T28"], "name": "Far"})).unwrap();
    let mut h = harness(app);
    let far = |h: &mut Harness<'_, SoundApp>| {
        let at = h.get_by_role_and_label(Role::CheckBox, "Far").rect().center();
        right_click(h, at);
    };
    far(&mut h);
    h.get_by_label("Hide Tracks in Group").click();
    h.run_steps(3);
    assert!(h.state().engine.session().tracks.iter().any(|t| t.name == "T28" && t.hidden));
    far(&mut h);
    h.get_by_label("Tracks").click();
    h.run_steps(3);
    // The Tracks list has a T28 row too; the submenu's item is the one furthest right.
    let item = h.get_all_by_role_and_label(Role::Button, "T28").max_by(|a, b| a.rect().min.x.total_cmp(&b.rect().min.x)).unwrap();
    item.click();
    h.run_steps(4);
    let t28 = id(&h, "T28");
    assert!(h.state().engine.session().tracks.iter().any(|t| t.id.0 == t28 && !t.hidden), "the track is shown again");
    let row = h.state().edit_layout.rows.iter().find(|(t, _)| *t == t28).expect("T28 has a row").1;
    let view = h.state().edit_layout.timeline;
    assert!(row[1] >= view[1] && row[3] <= view[3], "T28's row {row:?} is inside the Edit window's track area {view:?}");

    h.state_mut().ui.window = MainWindow::Mix;
    h.run_steps(4);
    let at = plate(&h, "T28").expect("T28's strip is drawn in the Mix window");
    assert!((0.0..1400.0).contains(&at.x), "T28's strip is on screen: {at:?}");
}

#[test]
fn tab_reaches_the_new_group_button_and_the_keyboard_works_a_groups_menu() {
    let mut h = harness(session(5));
    h.get_by_label("<ALL>").focus();
    h.run_steps(1);
    // Back over the search box and past the button to the control before it, then forward again with Tab.
    h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    h.run_steps(1);
    assert!(h.get_by_role_and_label(Role::TextInput, "Find groups").is_focused(), "the box is between the two");
    h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    h.run_steps(1);
    assert!(h.get_by_label_contains("New Group").is_focused(), "Shift+Tab from the box reaches the button");
    h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    h.run_steps(1);
    assert!(!h.get_by_label_contains("New Group").is_focused());
    h.key_press(Key::Tab);
    h.run_steps(1);
    assert!(h.get_by_label_contains("New Group").is_focused(), "Tab reaches the button from the control before it");

    // On over the box and <ALL> to the group's row, open its menu with Shift+F10, Tab to an action and choose it with Enter.
    h.key_press(Key::Tab);
    h.run_steps(1);
    h.key_press(Key::Tab);
    h.run_steps(1);
    h.key_press(Key::Tab);
    h.run_steps(1);
    assert!(h.get_by_role_and_label(Role::CheckBox, "Pair").is_focused());
    h.key_press_modifiers(Modifiers::SHIFT, Key::F10);
    h.run_steps(3);
    let mut found = false;
    for _ in 0..12 {
        if h.query_by_label("Hide Tracks in Group").is_some_and(|n| n.is_focused()) {
            found = true;
            break;
        }
        h.key_press(Key::Tab);
        h.run_steps(1);
    }
    assert!(found, "Tab walks the menu's items");
    h.key_press(Key::Enter);
    h.run_steps(3);
    let hidden: Vec<String> = h.state().engine.session().tracks.iter().filter(|t| t.hidden).map(|t| t.name.clone()).collect();
    assert_eq!(hidden, ["T02", "T04"]);
}

#[test]
fn shift_f10_puts_the_focus_on_the_menus_first_item() {
    let mut h = harness(session(5));
    h.get_by_role_and_label(Role::CheckBox, "Pair").focus();
    h.run_steps(1);
    h.key_press_modifiers(Modifiers::SHIFT, Key::F10);
    h.run_steps(3);
    assert!(h.get_by_label("Select Tracks in Group").is_focused(), "the menu's first item has the focus");
}

#[test]
fn enter_right_after_shift_f10_chooses_the_menus_first_item_not_the_row() {
    // Typed fast, in the same frame as the menu key or the next: Enter belongs to the menu, so it chooses
    // its first item; it does not reach the row behind the menu and switch the group off.
    for gap in [0, 1] {
        let mut h = harness(session(5));
        h.get_by_role_and_label(Role::CheckBox, "Pair").focus();
        h.run_steps(1);
        h.key_press_modifiers(Modifiers::SHIFT, Key::F10);
        h.run_steps(gap);
        h.key_press(Key::Enter);
        h.run_steps(3);
        let s = h.state().engine.session();
        assert!(s.groups[0].active, "gap {gap}: the group is still on");
        assert_eq!(s.edit.selected_tracks, s.groups[0].members, "gap {gap}: Select Tracks in Group ran");
        assert!(h.get_by_role_and_label(Role::CheckBox, "Pair").is_focused(), "gap {gap}: the focus is back on the row");
    }
}

#[test]
fn escape_from_a_groups_menu_gives_the_focus_back_to_its_row() {
    let mut h = harness(session(5));
    h.get_by_role_and_label(Role::CheckBox, "Pair").focus();
    h.run_steps(1);
    h.key_press_modifiers(Modifiers::SHIFT, Key::F10);
    h.run_steps(3);
    assert!(h.get_by_label("Select Tracks in Group").is_focused());
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("Select Tracks in Group").is_none(), "Escape closed the menu");
    assert!(h.get_by_role_and_label(Role::CheckBox, "Pair").is_focused(), "the row has the focus back");
    // So the menu key works again straight away.
    h.key_press_modifiers(Modifiers::SHIFT, Key::F10);
    h.run_steps(3);
    assert!(h.get_by_label("Select Tracks in Group").is_focused(), "the menu opens again");
}

#[test]
fn closing_the_dialog_from_a_track_menu_gives_the_focus_back_to_the_track() {
    for item in ["Group...", "Delete"] {
        let mut h = harness(session(5));
        let row = h.state().edit_layout.rows.iter().find(|(t, _)| *t == id(&h, "T03")).unwrap().1;
        let at = egui::pos2(row[0] + 60.0, row[1] + 10.0);
        right_click(&mut h, at);
        h.get_by_label(item).click();
        h.run_steps(3);
        assert!(h.state().dialogs.open.is_some(), "{item} opens its dialog");
        // Work in the dialog, so the focus has left the track, then close it. Delete's question opens on its Delete button.
        if item == "Group..." {
            h.get_by_role_and_label(Role::TextInput, "Name").click();
            h.run_steps(2);
            assert!(h.get_by_role_and_label(Role::TextInput, "Name").is_focused());
        } else {
            assert!(h.get_by_role_and_label(Role::Button, "Delete").is_focused());
        }
        h.key_press(Key::Escape);
        h.run_steps(4);
        assert!(h.state().dialogs.open.is_none(), "Escape closes {item}'s dialog");
        let focused = h.ctx.memory(|m| m.focused()).expect("a control has the focus");
        let rect = h.ctx.read_response(focused).expect("the focused control is drawn").rect;
        // Not just any control under the point (the whole Session view takes a lost focus): one on the track's row.
        assert!(
            rect.contains(at) && rect.height() <= row[3] - row[1] + 1.0,
            "after {item}, the focus is on the control the menu was opened from: {rect:?}, row {row:?}"
        );
    }
}

#[test]
fn a_duplicate_name_already_in_use_keeps_the_dialog_open_with_its_values() {
    let mut h = harness(session(5));
    group_menu(&mut h);
    h.get_by_label("Duplicate…").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::TextInput, "Name").click();
    h.run_steps(1);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.get_by_role_and_label(Role::TextInput, "Name").type_text("Pair");
    h.run_steps(2);
    h.get_by_role_and_label(Role::CheckBox, "T05").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "OK").click();
    h.run_steps(3);
    assert_eq!(h.state().engine.session().groups.len(), 1, "the name is taken, so nothing is made");
    let kept = match &h.state().dialogs.open {
        Some(Dialog::Group { id: None, name, members, .. }) => Some((name.clone(), members.iter().filter(|m| m.2).count())),
        _ => None,
    };
    assert_eq!(kept, Some(("Pair".to_string(), 3)), "the dialog stays open with what was typed and ticked");
    // Fixing the name and pressing OK again still makes a copy, not a new group.
    h.get_by_role_and_label(Role::TextInput, "Name").click();
    h.run_steps(1);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.get_by_role_and_label(Role::TextInput, "Name").type_text("Backing");
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "OK").click();
    h.run_steps(3);
    let s = h.state().engine.session();
    assert!(h.state().dialogs.open.is_none());
    assert_eq!(s.groups.len(), 2);
    assert_eq!(s.groups[1].name, "Backing");
    assert_eq!(s.groups[1].members.len(), 3);
}

#[test]
fn choosing_a_track_from_the_tracks_submenu_by_keyboard_gives_the_focus_back_to_the_row() {
    let mut h = harness(session(5));
    h.get_by_role_and_label(Role::CheckBox, "Pair").focus();
    h.run_steps(1);
    h.key_press_modifiers(Modifiers::SHIFT, Key::F10);
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Tracks").click();
    h.run_steps(3);
    let item = h.get_all_by_role_and_label(Role::Button, "T04").last().expect("the submenu lists T04").accesskit_node().id();
    h.get_all_by_role_and_label(Role::Button, "T04").find(|n| n.accesskit_node().id() == item).unwrap().focus();
    h.run_steps(2);
    assert!(
        h.get_all_by_role_and_label(Role::Button, "T04").any(|n| n.accesskit_node().id() == item && n.is_focused()),
        "the submenu item has the focus"
    );
    h.key_press(Key::Enter);
    h.run_steps(4);
    assert!(h.query_by_label("Select Tracks in Group").is_none(), "the menu closed");
    assert!(h.get_by_role_and_label(Role::CheckBox, "Pair").is_focused(), "the focus is back on the row");
}

#[test]
fn undo_closes_an_open_duplicate_so_it_cannot_copy_a_group_that_took_its_id() {
    let mut h = harness(session(5));
    let pair = h.state().engine.session().groups[0].id;
    group_menu(&mut h);
    h.get_by_label("Duplicate…").click();
    h.run_steps(3);
    assert!(h.state().dialogs.open.is_some());
    // Undo the group's creation, then make another group: it takes the freed id.
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.state_mut().run("track.group", json!({"tracks": ["T01", "T03"], "name": "Other"})).unwrap();
    h.run_steps(3);
    assert_eq!(h.state().engine.session().groups[0].id, pair, "the new group reuses the old id");
    assert!(h.state().dialogs.open.is_none(), "the duplicate closed when history moved");
    // So nothing is left to confirm: no copy of the other group can be made.
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().engine.session().groups.len(), 1);
}

#[test]
fn a_dialog_chosen_from_a_groups_menu_keeps_the_row_from_taking_keys_until_it_closes() {
    let mut h = harness(session(5));
    h.get_by_role_and_label(Role::CheckBox, "Pair").focus();
    h.run_steps(1);
    h.key_press_modifiers(Modifiers::SHIFT, Key::F10);
    h.run_steps(3);
    h.get_by_label("Modify Group…").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(4);
    assert!(h.state().dialogs.open.is_some(), "Modify Group is open");
    assert!(!h.get_by_role_and_label(Role::CheckBox, "Pair").is_focused(), "the row behind the dialog does not have the focus");
    h.key_press(Key::Space);
    h.run_steps(3);
    assert!(h.state().engine.session().groups[0].active, "Space did not switch the group off behind the dialog");
    h.key_press(Key::Escape);
    h.run_steps(4);
    assert!(h.state().dialogs.open.is_none());
    assert!(h.get_by_role_and_label(Role::CheckBox, "Pair").is_focused(), "closing the dialog gives the focus back to the row");
}

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.key_press(key);
    h.run_steps(3);
}

/// Opens the Groups menu with the keyboard alone.
fn groups_menu(h: &mut Harness<'_, SoundApp>) {
    h.get_by_role_and_label(Role::Button, "Groups Menu").focus();
    h.run_steps(1);
    press(h, Key::Enter);
}

/// #1990: the whole menu works from the keyboard, and the focus comes back to its button.
#[test]
fn the_groups_menu_opens_and_runs_from_the_keyboard() {
    let mut h = harness(session(5));
    assert!(h.get_by_role_and_label(Role::Button, "Groups Menu").accesskit_node().has_popup().is_some(), "it says it opens a menu");
    groups_menu(&mut h);
    assert!(h.get_by_role_and_label(Role::Button, "New Group…").is_focused(), "the first item takes the focus");
    assert!(h.get_by_label("Restore Previously Shown Tracks").accesskit_node().is_disabled(), "no group command changed the view");
    press(&mut h, Key::Escape);
    assert!(h.get_by_role_and_label(Role::Button, "Groups Menu").is_focused());

    groups_menu(&mut h);
    h.get_by_label("Delete Active Groups").focus();
    h.run_steps(1);
    press(&mut h, Key::Enter);
    assert!(h.state().engine.session().groups.is_empty());
    assert!(h.get_by_role_and_label(Role::Button, "Groups Menu").is_focused());
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(3);
    assert_eq!(h.state().engine.session().groups.len(), 1, "Ctrl+Z works with the button focused");
}

#[test]
fn the_groups_menu_restores_the_tracks_a_group_command_hid() {
    let mut h = harness(session(5));
    let before: Vec<bool> = h.state().engine.session().tracks.iter().map(|t| t.hidden).collect();
    h.state_mut().run("track.group_show_only", json!({"group": "Pair"})).unwrap();
    groups_menu(&mut h);
    h.get_by_label("Restore Previously Shown Tracks").click();
    h.run_steps(3);
    assert_eq!(h.state().engine.session().tracks.iter().map(|t| t.hidden).collect::<Vec<_>>(), before);
}

#[test]
fn display_leaves_out_the_groups_that_do_not_link_edits_and_the_title_says_so() {
    let mut app = session(5);
    app.run("track.group", json!({"tracks": ["T01"], "name": "Faders", "edit": false})).unwrap();
    let mut h = harness(app);
    groups_menu(&mut h);
    h.get_by_label("Display").click();
    h.run_steps(3);
    assert!(
        h.get_by_role_and_label(Role::RadioButton, "All Groups").accesskit_node().toggled() == Some(egui::accesskit::Toggled::True),
        "the choice in force is marked"
    );
    h.get_by_role_and_label(Role::RadioButton, "Edit Groups").click();
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::CheckBox, "Pair").is_some());
    assert!(h.query_by_role_and_label(Role::CheckBox, "Faders").is_none());
    let titled = h.output().shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.job.text == "EDIT GROUPS"));
    assert!(titled, "a list that leaves groups out says so");
}

#[test]
fn modify_group_in_the_groups_menu_opens_that_group() {
    let mut h = harness(session(5));
    let pair = h.state().engine.session().groups[0].id;
    groups_menu(&mut h);
    h.get_by_label("Modify Group").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "a Pair").click();
    h.run_steps(3);
    assert!(matches!(&h.state().dialogs.open, Some(Dialog::Group { id: Some(id), .. }) if *id == pair));
}

/// A click leaves the focus alone, so Space still plays; an arrow key then moves into the menu.
#[test]
fn an_arrow_key_moves_into_the_groups_menu_opened_with_the_pointer() {
    let mut h = harness(session(5));
    let at = h.get_by_role_and_label(Role::Button, "Groups Menu").rect().center();
    h.event(Event::PointerMoved(at));
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
    h.run_steps(2);
    assert!(!h.get_by_role_and_label(Role::Button, "New Group…").is_focused());
    press(&mut h, Key::ArrowDown);
    assert!(h.get_by_role_and_label(Role::Button, "New Group…").is_focused(), "the first item, not the second");
    press(&mut h, Key::Enter);
    assert!(create_group_members(h.state()).is_some(), "Enter chooses it");
}

/// Show Only on a group of every track leaves none hidden, but there is an earlier view to forget.
#[test]
fn show_all_tracks_can_be_chosen_while_there_is_a_view_to_restore() {
    let mut app = session(5);
    let all: Vec<u64> = app.engine.session().tracks.iter().map(|t| t.id.0).collect();
    app.run("track.group", json!({"tracks": all, "name": "Everything"})).unwrap();
    app.run("track.hide", json!({"tracks": [all[0]], "hidden": true})).unwrap();
    app.run("track.group_show_only", json!({"group": "Everything"})).unwrap();
    assert!(app.engine.session().tracks.iter().all(|t| !t.hidden));
    let mut h = harness(app);
    group_menu(&mut h);
    assert!(!h.get_by_label("Show All Tracks").accesskit_node().is_disabled());
}

/// Delete Active Groups also deletes the active groups the Display choice leaves out of the list: the status line says
/// how many went, and how many of them the list was not showing.
#[test]
fn delete_active_groups_says_how_many_went_and_how_many_the_list_was_not_showing() {
    for display in ["all", "edit"] {
        let mut app = session(5);
        app.run("track.group", json!({"tracks": ["T01"], "name": "Faders", "edit": false})).unwrap();
        app.run("view.groups_display", json!({"show": display})).unwrap();
        let mut h = harness(app);
        groups_menu(&mut h);
        h.get_by_label("Delete Active Groups").focus();
        h.run_steps(1);
        press(&mut h, Key::Enter);
        assert!(h.state().engine.session().groups.is_empty(), "{display}: both groups went");
        let status = h.state().ui.status.clone();
        assert!(!status.is_empty(), "{display}: the status line says something");
        assert_eq!(status.contains("not shown"), display == "edit", "{display}: {status}");
    }
}

/// A double click selects a suspended group's tracks and leaves the group to come back with the others. Two clicks apart
/// switch it on and off by hand, and it stays off.
#[test]
fn a_double_click_on_a_suspended_group_leaves_it_to_be_resumed() {
    for (steps_between, back) in [(1, true), (60, false)] {
        let mut h = harness(session(4));
        h.state_mut().run("track.group_suspend_all", json!({})).unwrap();
        h.run_steps(2);
        let at = h.get_by_role_and_label(Role::CheckBox, "Pair").rect().center();
        h.hover_at(at);
        for _ in 0..2 {
            for pressed in [true, false] {
                h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
                h.step();
            }
            h.run_steps(steps_between);
        }
        let active = |h: &Harness<'_, SoundApp>| h.state().engine.session().groups[0].active;
        assert!(!active(&h));
        let selected: Vec<_> = h.state().engine.session().edit.selected_tracks.iter().map(|t| t.0).collect();
        let expected = if back { vec![id(&h, "T02"), id(&h, "T04")] } else { vec![] };
        assert_eq!(selected, expected, "{steps_between} steps between the clicks");
        h.state_mut().run("track.group_suspend_all", json!({})).unwrap();
        assert_eq!(active(&h), back, "{steps_between} steps between the clicks");
    }
}
