use egui::accesskit::Role;
use egui::{Event, Modifiers, PointerButton, Pos2, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp, menus};

fn press(h: &mut Harness<'_, SoundApp>, pos: Pos2, pressed: bool) {
    h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

/// #399: in Track > Group..., dragging down the Tracks list adds every track it passes, and OK
/// groups them all.
#[test]
fn dragging_down_the_group_dialogs_track_list_adds_each_track() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let tracks: Vec<(u64, String)> = app.engine.session().tracks.iter().map(|t| (t.id.0, t.name.clone())).collect();
    assert!(tracks.len() >= 4);
    app.run("edit.select", json!({"tracks": [tracks[0].0], "exact": true})).unwrap();
    menus::invoke_menu(&mut app, "track.group", "Track > Group...");
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    let at: Vec<Pos2> = tracks[1..4].iter().map(|(_, n)| h.get_by_role_and_label(Role::CheckBox, n).rect().center()).collect();
    h.event(Event::PointerMoved(at[0]));
    h.run_steps(1);
    press(&mut h, at[0], true);
    for p in &at[1..] {
        h.event(Event::PointerMoved(*p));
        h.run_steps(2);
    }
    press(&mut h, at[2], false);
    h.get_by_role_and_label(Role::Button, "OK").click();
    h.run_steps(2);
    let session = h.state().engine.session();
    let members: Vec<u64> = session.groups.last().map(|g| g.members.iter().map(|m| m.0).collect()).unwrap_or_default();
    assert_eq!(members, tracks[..4].iter().map(|t| t.0).collect::<Vec<_>>());
}

/// The Groups list's Modify Group… reopens the creation dialog on an existing group: it comes up
/// pre-filled, and OK edits that group in place instead of adding a second one.
#[test]
fn modify_group_dialog_edits_the_existing_group() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let tracks: Vec<(u64, String)> = app.engine.session().tracks.iter().map(|t| (t.id.0, t.name.clone())).collect();
    assert!(tracks.len() >= 2);
    let g = app.run("track.group", json!({"tracks": [tracks[0].0], "name": "Drums"})).unwrap()["group"].as_u64().unwrap();

    assert!(app.dialogs.open_modify_group(&app.engine, soundcraft_model::GroupId(g)));
    assert_eq!(app.dialogs.open_name(), Some("modify_group"));
    // Pre-filled from the group, not from the track selection.
    let Some(soundcraft_ui_egui::dialogs::Dialog::Group { id, name, edit, mix, members, .. }) = &app.dialogs.open else {
        panic!("Modify Group… did not open the group dialog");
    };
    assert_eq!((id.map(|i| i.0), name.as_str(), *edit, *mix), (Some(g), "Drums", true, true));
    assert_eq!(members.iter().filter(|m| m.2).map(|m| m.0).collect::<Vec<_>>(), vec![tracks[0].0]);

    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    // Add a second track and submit.
    h.get_by_role_and_label(Role::CheckBox, &tracks[1].1).click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "OK").click();
    h.run_steps(2);

    let session = h.state().engine.session();
    assert_eq!(session.groups.len(), 1, "Modify edits the group in place rather than creating another");
    let gr = &session.groups[0];
    assert_eq!(gr.id.0, g);
    assert_eq!(gr.name, "Drums");
    assert_eq!(gr.members.iter().map(|m| m.0).collect::<Vec<_>>(), vec![tracks[0].0, tracks[1].0]);
}

fn harness(app: SoundApp) -> Harness<'static, SoundApp> {
    Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    )
}

const OWN_TRACK: &str = "Group track: one fader, inserts and sends for the whole group";

/// The dialog with the group's own track unticked, so that it links its members.
fn linking(app: SoundApp) -> Harness<'static, SoundApp> {
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_role_and_label(Role::CheckBox, OWN_TRACK).click();
    h.run_steps(2);
    h
}

/// #2230: the group dialog's Attributes choose what the new group links, by pointer or keyboard,
/// and OK passes them to `track.group`.
#[test]
fn group_dialog_attributes_choose_what_the_group_links() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let first = app.engine.session().tracks[0].id.0;
    app.run("edit.select", json!({"tracks": [first], "exact": true})).unwrap();
    menus::invoke_menu(&mut app, "track.group", "Track > Group...");
    let mut h = linking(app);
    h.run_steps(3);
    // Every track control has a named checkbox, and the defaults start ticked. The inserts and sends have none.
    for a in soundcraft_engine::cmd::GROUP_ATTRIBUTES {
        let name = a.slot.map_or(a.label.to_string(), |s| a.label.replace("{}", &char::from(b'A' + s as u8).to_string()));
        if a.slot.is_some() {
            assert!(h.query_by_role_and_label(Role::CheckBox, &name).is_none(), "`{name}` isn't offered");
            continue;
        }
        let on = h.get_by_role_and_label(Role::CheckBox, &name).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True);
        assert_eq!(on, soundcraft_engine::cmd::DEFAULT_GROUP_ATTRIBUTES.contains(&a.id), "`{name}` starts wrong");
    }
    h.get_by_role_and_label(Role::CheckBox, "Main pan").click();
    h.run_steps(2);
    // By keyboard: focus the box and press Space.
    h.get_by_role_and_label(Role::CheckBox, "Mix record enable").focus();
    h.run_steps(1);
    h.key_press(egui::Key::Space);
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "OK").click();
    h.run_steps(2);
    let g = h.state().engine.session().groups.last().cloned().expect("OK made no group");
    assert_eq!(g.attributes, ["volume", "mute", "pan", "solo"]);
}

/// Modify Group keeps the attributes a group was saved with, also ones this build doesn't know,
/// unless the user changes them.
#[test]
fn modify_group_dialog_keeps_untouched_attributes() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let first = app.engine.session().tracks[0].id.0;
    let g = app.run("track.group", json!({"tracks": [first], "attributes": ["pan"]})).unwrap()["group"].as_u64().unwrap();
    app.engine.session_mut().groups[0].attributes.push("future_control".into());
    assert!(app.dialogs.open_modify_group(&app.engine, soundcraft_model::GroupId(g)));
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "OK").click();
    h.run_steps(2);
    assert_eq!(h.state().engine.session().groups[0].attributes, ["pan", "future_control"]);

    // Changed, the dialog sends the boxes it shows.
    let st = h.state_mut();
    assert!(st.dialogs.open_modify_group(&st.engine, soundcraft_model::GroupId(g)));
    h.run_steps(3);
    h.get_by_role_and_label(Role::CheckBox, "Main volume").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "OK").click();
    h.run_steps(2);
    assert_eq!(h.state().engine.session().groups[0].attributes, ["volume", "pan"]);
}

/// The Attributes boxes are reached with Tab from the dialog's first control, in order, and Space
/// toggles the one with focus.
#[test]
fn group_dialog_attributes_are_reached_by_tab() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let first = app.engine.session().tracks[0].id.0;
    app.run("edit.select", json!({"tracks": [first], "exact": true})).unwrap();
    menus::invoke_menu(&mut app, "track.group", "Track > Group...");
    let mut h = linking(app);
    h.run_steps(3);
    h.get_by_role_and_label(Role::TextInput, "Name").focus();
    h.run_steps(2);
    let mut reached = false;
    for _ in 0..200 {
        h.key_press(egui::Key::Tab);
        h.run_steps(1);
        if h.query_by_role_and_label(Role::CheckBox, "Mix solo").is_some_and(|n| n.is_focused()) {
            reached = true;
            break;
        }
    }
    assert!(reached, "Tab never reached the Mix solo box");
    h.key_press(egui::Key::Space);
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "OK").click();
    h.run_steps(2);
    let g = h.state().engine.session().groups.last().cloned().expect("OK made no group");
    assert!(!g.attributes.iter().any(|a| a == "solo"), "Space on the focused box unticked Solo: {:?}", g.attributes);
}

fn preset_announcements(h: &Harness<'_, SoundApp>, text: &str) -> usize {
    h.query_all_by_label_contains(text).filter(|node| node.accesskit_node().data().live() == Some(egui::accesskit::Live::Polite)).count()
}

/// #2230: the group dialog saves its Attributes boxes as a preset in the user's preset folder,
/// and picking that preset later sets the boxes back to it.
#[test]
fn group_dialog_saves_and_loads_attribute_presets() {
    const SAVE_REFUSAL: &str = "Another preset already uses this file name";
    const LOAD_FAILURE: &str = "Could not load the preset";
    let dir = std::env::temp_dir().join(format!("soundcraft-group-attribute-presets-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.preset_dir = Some(dir.clone());
    let first = app.engine.session().tracks[0].id.0;
    app.run("edit.select", json!({"tracks": [first], "exact": true})).unwrap();
    menus::invoke_menu(&mut app, "track.group", "Track > Group...");
    let mut h = linking(app);
    h.run_steps(3);
    // Save the defaults without Main volume, under a name of our own.
    h.get_by_role_and_label(Role::CheckBox, "Main volume").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::TextInput, "Preset name").focus();
    h.run_steps(2);
    h.key_press(egui::Key::End);
    h.event(Event::Text(" drums".into()));
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Save preset").click();
    h.run_steps(2);
    let saved: Vec<std::path::PathBuf> =
        std::fs::read_dir(dir.join("Group Attributes")).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    assert_eq!(saved.len(), 1, "Save preset wrote {saved:?}");
    let stem = saved[0].file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_string();
    assert!(stem.ends_with("drums"), "the preset is named from the field: {stem}");

    // Another preset in the same file: saving is refused, and the dialog says so in a live region.
    let mut other: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&saved[0]).unwrap()).unwrap();
    other["name"] = json!("Another name");
    std::fs::write(&saved[0], other.to_string()).unwrap();
    h.get_by_role_and_label(Role::Button, "Save preset").click();
    h.run_steps(2);
    assert_eq!(preset_announcements(&h, SAVE_REFUSAL), 1, "the dialog announces the refusal once");
    assert_eq!(
        h.query_all_by_label(SAVE_REFUSAL)
            .filter(|node| {
                let node = node.accesskit_node();
                node.role() == Role::Label && node.data().live().is_none()
            })
            .count(),
        1,
        "the Edit status also keeps a readable passive copy"
    );
    assert!(std::fs::read_to_string(&saved[0]).unwrap().contains("Another name"), "the other preset is kept");

    // A preset this build can't read: the dialog says so in its live region, and the boxes stay.
    std::fs::write(
        dir.join("Group Attributes").join("newer.json"),
        r#"{"format":"soundcraft-group-attributes","version":2,"name":"newer","attributes":["pan"]}"#,
    )
    .unwrap();
    h.get_by_role_and_label(Role::ComboBox, "Attribute preset").click();
    h.run_steps(3);
    h.query_all_by_label("newer").last().expect("the newer preset is listed").click();
    h.run_steps(3);
    let announcing = |text: &str| -> Vec<_> {
        let nodes = h.query_all_by_label_contains(text).map(|node| node.accesskit_node());
        nodes.filter(|node| node.data().live().is_some()).map(|node| node.id()).collect()
    };
    let failure = announcing(LOAD_FAILURE);
    assert_eq!(failure.len(), 1, "the failure is announced once");
    assert_eq!(announcing("preset version 2 is newer than this Orion-Studio reads"), failure, "and its reason, in the same message");

    // Change the boxes, then pick the preset: it puts them back.
    h.get_by_role_and_label(Role::CheckBox, "Main pan").click();
    h.get_by_role_and_label(Role::CheckBox, "Mix solo").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::ComboBox, "Attribute preset").click();
    h.run_steps(3);
    h.query_all_by_label(&stem).last().expect("the preset is listed").click();
    h.run_steps(3);
    assert_eq!(preset_announcements(&h, LOAD_FAILURE), 0, "a good load clears the dialog's failure");
    h.get_by_role_and_label(Role::Button, "OK").click();
    h.run_steps(2);
    let mut got = h.state().engine.session().groups.last().cloned().expect("OK made no group").attributes;
    got.sort();
    assert_eq!(got, ["mute", "record", "solo"]);
    // The next group dialog starts without the last one's refusal.
    menus::invoke_menu(h.state_mut(), "track.group", "Track > Group...");
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Save preset");
    assert_eq!(preset_announcements(&h, SAVE_REFUSAL), 0, "a closed dialog's outcome is gone");

    // Refused again, then the session is replaced, which closes the dialog without Cancel: the
    // next group dialog still starts clean.
    h.get_by_role_and_label(Role::Button, "Save preset").click();
    h.run_steps(2);
    assert_eq!(preset_announcements(&h, SAVE_REFUSAL), 1, "the reopened dialog announces a new refusal");
    h.state_mut().run("session.new", json!({"replace": true})).unwrap();
    h.state_mut().run("track.new", json!({"count": 1, "name": "Solo", "format": "mono"})).unwrap();
    let solo = h.state().engine.session().tracks[0].id.0;
    h.state_mut().run("edit.select", json!({"tracks": [solo], "exact": true})).unwrap();
    h.run_steps(2);
    menus::invoke_menu(h.state_mut(), "track.group", "Track > Group...");
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Save preset");
    assert_eq!(preset_announcements(&h, SAVE_REFUSAL), 0, "a replaced session's dialog outcome is gone");

    // A blank name saves as "untitled", and saving it again updates that preset, not a clash.
    h.get_by_role_and_label(Role::TextInput, "Preset name").focus();
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
    h.key_press(egui::Key::Backspace);
    h.run_steps(2);
    for _ in 0..2 {
        h.get_by_role_and_label(Role::Button, "Save preset").click();
        h.run_steps(2);
    }
    let untitled = dir.join("Group Attributes").join("untitled.json").exists();
    let clash = preset_announcements(&h, SAVE_REFUSAL) != 0;
    let _ = std::fs::remove_dir_all(&dir);
    assert!(untitled && !clash, "saved: {untitled}, refused: {clash}");
}

/// Enter in the Preset name field saves the preset; it doesn't press the group dialog's OK.
#[test]
fn enter_in_the_preset_name_saves_the_preset_not_the_group() {
    let dir = std::env::temp_dir().join(format!("soundcraft-group-preset-enter-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.preset_dir = Some(dir.clone());
    let first = app.engine.session().tracks[0].id.0;
    app.run("edit.select", json!({"tracks": [first], "exact": true})).unwrap();
    let groups = app.engine.session().groups.len();
    menus::invoke_menu(&mut app, "track.group", "Track > Group...");
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_role_and_label(Role::TextInput, "Preset name").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    let saved = std::fs::read_dir(dir.join("Group Attributes")).map(|rd| rd.flatten().count()).unwrap_or(0);
    let made = h.state().engine.session().groups.len();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(saved, 1, "Enter saved the preset");
    assert_eq!(made, groups, "Enter did not make the group");
    h.get_by_role_and_label(Role::Button, "Save preset");
}

/// In a short window the group dialog keeps OK in view, and its attributes and preset controls
/// scroll into view instead of falling off the bottom.
#[test]
fn group_dialog_fits_a_short_window() {
    const SIZE: egui::Vec2 = vec2(1200.0, 420.0);
    let dir = std::env::temp_dir().join(format!("soundcraft-group-dialog-short-{}", std::process::id()));
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.preset_dir = Some(dir.clone());
    let first = app.engine.session().tracks[0].id.0;
    app.run("edit.select", json!({"tracks": [first], "exact": true})).unwrap();
    menus::invoke_menu(&mut app, "track.group", "Track > Group...");
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(SIZE).build_ui_state(
        |ui, app: &mut SoundApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    h.run_steps(3);
    let ok = h.get_by_role_and_label(Role::Button, "OK").rect();
    assert!(ok.bottom() <= SIZE.y && ok.top() >= 0.0, "OK is in view: {ok:?}");
    // Wheel events go through the app's input hook, as a window's would.
    let step = |h: &mut Harness<'_, SoundApp>| {
        let mut raw = std::mem::take(h.input_mut());
        let ctx = h.ctx.clone();
        h.state_mut().raw_input_hook(&ctx, &mut raw);
        *h.input_mut() = raw;
        h.step();
    };
    // Over the form, just below its Name field.
    let over = h.get_by_role_and_label(Role::TextInput, "Name").rect().center_bottom() + vec2(0.0, 12.0);
    h.state_mut().synthetic.push(Event::PointerMoved(over));
    step(&mut h);
    for _ in 0..40 {
        h.state_mut().synthetic.push(Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0.0, -3.0),
            modifiers: Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        });
        step(&mut h);
    }
    for _ in 0..10 {
        step(&mut h);
    }
    let save = h.get_by_role_and_label(Role::Button, "Save preset").rect();
    assert!(save.bottom() <= SIZE.y, "scrolling brings Save preset into view: {save:?}");
    let ok = h.get_by_role_and_label(Role::Button, "OK").rect();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(ok.bottom() <= SIZE.y && ok.top() >= 0.0, "OK stays in view: {ok:?}");
}

/// In a short window, Tab to an attribute or the preset row below the visible part of the group
/// form scrolls it into view, so Space never toggles a box the user can't see.
#[test]
fn tab_to_a_clipped_attribute_scrolls_it_into_view() {
    const SIZE: egui::Vec2 = vec2(1200.0, 420.0);
    let dir = std::env::temp_dir().join(format!("soundcraft-group-dialog-tab-{}", std::process::id()));
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.preset_dir = Some(dir.clone());
    let first = app.engine.session().tracks[0].id.0;
    app.run("edit.select", json!({"tracks": [first], "exact": true})).unwrap();
    menus::invoke_menu(&mut app, "track.group", "Track > Group...");
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(SIZE).build_ui_state(
        |ui, app: &mut SoundApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    h.run_steps(3);
    let ok = h.get_by_role_and_label(Role::Button, "OK").rect();
    let ok_top = ok.top();
    // The lowest box of the form starts below the part that shows. A box the scroll area hides
    // reports its rect clipped to the visible part, so it shows up as shorter than a whole box.
    // The show dots of the track list behind it are check boxes too.
    let boxes: Vec<_> = h
        .query_all_by_role(Role::CheckBox)
        .filter_map(|n| n.accesskit_node().label().map(|l| (l, n.rect())))
        .filter(|(l, _)| !l.starts_with("Show "))
        .collect();
    let whole = boxes.iter().map(|b| b.1.height()).fold(0.0_f32, f32::max);
    let (label, start) = boxes.into_iter().max_by(|a, b| a.1.top().total_cmp(&b.1.top())).expect("the form's check boxes");
    assert!(start.top() >= ok_top || start.height() < whole, "`{label}` starts out of view: {start:?}, OK at {ok_top}");
    h.get_by_role_and_label(Role::TextInput, "Name").focus();
    h.run_steps(2);
    let focused = |h: &Harness<'_, SoundApp>| h.get_by_role_and_label(Role::CheckBox, &label).accesskit_node().is_focused();
    for _ in 0..200 {
        if focused(&h) {
            break;
        }
        h.key_press(egui::Key::Tab);
        h.run_steps(1);
    }
    assert!(focused(&h), "Tab reaches `{label}`");
    h.run_steps(3);
    let at = h.get_by_role_and_label(Role::CheckBox, &label).rect();
    assert!(at.top() >= 0.0 && at.bottom() <= ok_top && at.height() >= whole - 0.5, "`{label}` scrolled into view: {at:?}, OK at {ok_top}");

    // On to the preset row at the bottom of the form.
    let save_focused = |h: &Harness<'_, SoundApp>| h.get_by_role_and_label(Role::Button, "Save preset").accesskit_node().is_focused();
    for _ in 0..20 {
        if save_focused(&h) {
            break;
        }
        h.key_press(egui::Key::Tab);
        h.run_steps(1);
    }
    h.run_steps(3);
    let at = h.get_by_role_and_label(Role::Button, "Save preset").rect();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(save_focused(&h), "Tab reaches Save preset");
    assert!(at.top() >= 0.0 && at.bottom() <= ok_top && at.height() >= ok.height() - 0.5, "Save preset scrolled into view: {at:?}, OK at {ok_top}");
}

/// A group saved with insert or send controls linked, which the dialog no longer shows, has them taken off by OK.
#[test]
fn modify_group_takes_off_the_insert_and_send_links_it_does_not_show() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let first = app.engine.session().tracks[0].id.0;
    let links = json!({"tracks": [first], "attributes": ["volume", "insert_a_bypass", "send_b_level"]});
    let g = app.run("track.group", links).unwrap()["group"].as_u64().unwrap();
    assert!(app.dialogs.open_modify_group(&app.engine, soundcraft_model::GroupId(g)));
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "OK").click();
    h.run_steps(2);
    assert_eq!(h.state().engine.session().groups[0].attributes, ["volume"]);
}

/// Create Group also makes the group's own track, which the Edit window and the mixer show like any other.
#[test]
fn a_new_group_has_a_track_of_its_own_unless_it_is_unticked() {
    for own in [true, false] {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"count": 2, "format": "mono"})).unwrap();
        menus::invoke_menu(&mut app, "track.group", "Track > Group...");
        let mut h = harness(app);
        h.run_steps(3);
        if !own {
            h.get_by_role_and_label(Role::CheckBox, OWN_TRACK).click();
            h.run_steps(2);
        }
        h.get_by_role_and_label(Role::Button, "OK").click();
        h.run_steps(3);
        let s = h.state().engine.session();
        assert_eq!((s.groups.len(), s.tracks.len()), (1, if own { 3 } else { 2 }));
        if own {
            h.state_mut().run("window.mix", json!({})).unwrap();
            h.run_steps(3);
            h.get_by_label("Group 1 track name");
            // The members' faders move on their own.
            let ids: Vec<u64> = h.state().engine.session().tracks.iter().map(|t| t.id.0).collect();
            h.state_mut().run("mix.volume", json!({"track": ids[0], "db": -9.0})).unwrap();
            let levels: Vec<f32> = h.state().engine.session().tracks.iter().map(|t| t.mixer.volume_db).collect();
            assert_eq!(levels, [-9.0, 0.0, 0.0]);
        }
    }
}
