//! Enter on a focused dialog button, checkbox, radio button or combo box acts on that widget and does not press the
//! dialog's default button.

use std::path::PathBuf;

use craft_audio::EncodeFormat;
use egui::accesskit::Role;
use egui::epaint::ClippedShape;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_model::GroupId;
use soundcraft_ui_egui::dialogs::{Dialog, LoopBy, ask_to_save};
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
    h.run_steps(3);
    h
}

/// Runs the app until New Session has read its templates folder, which it does off the UI thread.
fn until_templates_read(h: &mut Harness<'_, SoundApp>) {
    for _ in 0..1000 {
        if h.query_by_label_contains(READING).is_none() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.run_steps(1);
    }
    panic!("New Session did not read its templates folder");
}

/// New Session's hint while it reads its templates folder.
const READING: &str = "Reading the templates folder";

/// Gives the button the keyboard focus, then presses Enter.
fn enter_on(h: &mut Harness<'_, SoundApp>, button: &str) {
    enter_on_widget(h, Role::Button, button);
}

/// Gives the widget the keyboard focus, then presses Enter.
fn enter_on_widget(h: &mut Harness<'_, SoundApp>, role: Role, label: &str) {
    h.get_by_role_and_label(role, label).focus();
    h.run_steps(2);
    h.event(Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(1);
    h.event(Event::Key { key: Key::Enter, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

#[test]
fn duplicate_tracks_menu_and_shortcut_use_a_frozen_selection_and_cancel_is_clean() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("edit.select", json!({"tracks": ["Kick", "Snare"]})).unwrap();
    app.run("track.group", json!({"tracks": ["Kick", "Snare"], "name": "Drums"})).unwrap();
    let before = app.engine.session_arc();
    let steps = app.engine.undo_history().len();
    menus::invoke_menu(&mut app, "track.duplicate", "Track > Duplicate...");
    let mut h = harness(app);
    assert_eq!(h.state().dialogs.open_name(), Some("duplicate_tracks"));
    use egui::accesskit::Toggled;
    use egui_kittest::kittest::NodeT;
    for label in ["Playlists", "Automation", "Inserts", "Sends"] {
        assert_eq!(h.get_by_role_and_label(Role::CheckBox, label).accesskit_node().toggled(), Some(Toggled::True));
    }
    assert_eq!(h.get_by_role_and_label(Role::CheckBox, "Group Membership").accesskit_node().toggled(), Some(Toggled::False));
    enter_on(&mut h, "Cancel");
    assert_eq!(h.state().dialogs.open_name(), None);
    assert_eq!(h.state().engine.session(), before.as_ref());
    assert_eq!(h.state().engine.undo_history().len(), steps);

    h.key_press_modifiers(Modifiers::ALT | Modifiers::SHIFT, Key::D);
    h.run_steps(3);
    assert_eq!(h.state().dialogs.open_name(), Some("duplicate_tracks"));
    h.key_press(Key::Escape);
    h.run_steps(2);
    assert_eq!(h.state().dialogs.open_name(), None);
    assert_eq!(h.state().engine.session(), before.as_ref());
    assert_eq!(h.state().engine.undo_history().len(), steps);

    menus::invoke_menu(h.state_mut(), "track.duplicate", "Track > Duplicate...");
    h.run_steps(2);
    h.get_by_role_and_label(Role::CheckBox, "Playlists").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::CheckBox, "Group Membership").click();
    h.run_steps(2);
    h.state_mut().run("edit.select", json!({"tracks": ["Bass"]})).unwrap();
    h.get_by_role_and_label(Role::Button, "Duplicate").click();
    h.run_steps(2);
    assert_eq!(h.state().dialogs.open_name(), None);
    let session = h.state().engine.session();
    assert_eq!(session.tracks.len(), before.tracks.len() + 2);
    assert!(session.track_by_name("Bass.dup").is_none());
    for name in ["Kick.dup", "Snare.dup"] {
        let track = session.track_by_name(name).unwrap();
        assert!(session.edit.selected_tracks.contains(&track.id));
        assert!(session.groups.iter().find(|group| group.name == "Drums").unwrap().members.contains(&track.id));
        assert!(track.playlists.iter().all(|playlist| playlist.clips.is_empty()));
    }
    assert_eq!(h.state().engine.undo_history().len(), steps + 1);
}

#[test]
fn duplicate_tracks_dialog_only_copies_clip_effects_when_playlists_are_selected() {
    for copy_playlists in [true, false] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let original = app.engine.session().track_by_name("Kick").unwrap().clips()[0].id;
        app.run("clip.effects_set", json!({"clip": original.0, "params": {"gain": -6.0}})).unwrap();
        app.run("edit.select", json!({"tracks": ["Kick"]})).unwrap();
        let undo = app.engine.undo_history().len();
        menus::invoke_menu(&mut app, "track.duplicate", "Track > Duplicate...");
        let mut h = harness(app);
        if !copy_playlists {
            h.get_by_role_and_label(Role::CheckBox, "Playlists").click();
            h.run_steps(2);
        }
        h.get_by_role_and_label(Role::Button, "Duplicate").click();
        h.run_steps(2);

        let s = h.state().engine.session();
        let copied = s.track_by_name("Kick.dup").unwrap();
        if copy_playlists {
            let new = copied.clips()[0].id;
            assert_ne!(new, original);
            assert_eq!(s.edit.values.get(&format!("clip_fx.{}.gain", new.0)), Some(&-6.0));
        } else {
            assert!(copied.playlists.iter().all(|playlist| playlist.clips.is_empty()));
        }
        assert_eq!(s.edit.values.get(&format!("clip_fx.{}.gain", original.0)), Some(&-6.0));
        assert_eq!(h.state().engine.undo_history().len(), undo + 1);
    }
}

#[test]
fn duplicate_tracks_uses_english_for_untranslated_group_membership() {
    use egui::accesskit::Toggled;
    use egui_kittest::kittest::NodeT;
    use soundcraft_ui_egui::localization::Language;

    for (language, automation) in [(Language::PortugueseBrazil, "Automa\u{e7}\u{e3}o"), (Language::SimplifiedChinese, "\u{81ea}\u{52a8}\u{5316}")] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.run("edit.select", json!({"tracks": ["Kick", "Snare"]})).unwrap();
        let mut h = harness(app);
        if language == Language::SimplifiedChinese {
            let families = h.ctx.fonts(|fonts| {
                fonts
                    .definitions()
                    .families
                    .keys()
                    .cloned()
                    .map(|family| egui::InsertFontFamily { family, priority: egui::FontPriority::Lowest })
                    .collect()
            });
            let han = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/fonts/NotoSansSC-SoundCraftSubset.ttf"));
            h.ctx.add_font(egui::FontInsert::new("test-bundled-han", egui::FontData::from_static(han), families));
        }
        h.state_mut().ui.language = language;
        menus::invoke_menu(h.state_mut(), "track.duplicate", "Track > Duplicate...");
        h.run_steps(3);
        assert_eq!(h.state().dialogs.open_name(), Some("duplicate_tracks"));
        assert_eq!(h.get_by_role_and_label(Role::CheckBox, automation).accesskit_node().toggled(), Some(Toggled::True));
        assert_eq!(h.get_by_role_and_label(Role::CheckBox, "Group Membership").accesskit_node().toggled(), Some(Toggled::False));
    }
}

#[test]
fn duplicate_tracks_dialog_rejects_missing_targets_and_closes_before_ids_can_be_reused() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("edit.select", json!({"tracks": ["Kick", "Snare"]})).unwrap();
    menus::invoke_menu(&mut app, "track.duplicate", "Track > Duplicate...");
    let mut h = harness(app);
    h.state_mut().run("track.delete", json!({"tracks": ["Snare"]})).unwrap();
    let after_delete = h.state().engine.session_arc();
    let steps = h.state().engine.undo_history().len();
    h.get_by_role_and_label(Role::Button, "Duplicate").click();
    h.run_steps(2);
    assert_eq!(h.state().engine.session(), after_delete.as_ref());
    assert_eq!(h.state().engine.undo_history().len(), steps);

    let old = h.state_mut().run("track.new", json!({"name": "To duplicate"})).unwrap();
    h.state_mut().run("edit.select", json!({"tracks": ["To duplicate"]})).unwrap();
    menus::invoke_menu(h.state_mut(), "track.duplicate", "Track > Duplicate...");
    assert_eq!(h.state().dialogs.open_name(), Some("duplicate_tracks"));
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(h.state().dialogs.open_name(), None);
    let new = h.state_mut().run("track.new", json!({"name": "Replacement"})).unwrap();
    assert_eq!(new["tracks"], old["tracks"], "history can recycle the captured ID");

    h.state_mut().run("edit.select", json!({"tracks": ["Replacement"]})).unwrap();
    menus::invoke_menu(h.state_mut(), "track.duplicate", "Track > Duplicate...");
    assert_eq!(h.state().dialogs.open_name(), Some("duplicate_tracks"));
    h.state_mut().run("session.new", json!({"replace": true})).unwrap();
    assert_eq!(h.state().dialogs.open_name(), None);
}

#[test]
fn enter_on_a_focused_cancel_closes_the_dialog_without_its_action() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let groups = app.engine.session().groups.len();
    menus::invoke_menu(&mut app, "track.group", "Track > Group...");
    let mut h = harness(app);
    assert_eq!(h.state().dialogs.open_name(), Some("group"));
    enter_on(&mut h, "Cancel");
    assert_eq!(h.state().dialogs.open_name(), None);
    assert_eq!(h.state().engine.session().groups.len(), groups);
}

#[test]
fn enter_on_a_focused_dont_save_closes_without_saving() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("mix.mute", json!({"track": "Kick"})).unwrap();
    menus::invoke_menu(&mut app, "session.close", "File > Close Session");
    let mut h = harness(app);
    assert_eq!(h.state().dialogs.open_name(), Some("save_changes"));
    enter_on(&mut h, "Don't Save");
    assert_eq!(h.state().dialogs.open_name(), None, "no Save As prompt");
    assert!(h.state().engine.session().tracks.is_empty());
}

#[test]
fn enter_on_a_focused_browse_browses_without_pressing_ok() {
    let picked = "picked/Song.scraft";
    let services = Services { pick_open: Some(Box::new(move |_, _| Some(PathBuf::from(picked)))), ..Services::default() };
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, services);
    menus::invoke_menu(&mut app, "session.open", "File > Open Session...");
    let mut h = harness(app);
    enter_on(&mut h, "Browse…");
    assert!(matches!(&h.state().dialogs.open, Some(Dialog::PathPrompt { path, .. }) if path == picked));
    assert!(h.state().engine.session().track_by_name("Kick").is_some(), "the demo session is still open");
}

#[test]
fn midi_export_browses_for_a_new_file() {
    let picked = "picked/New Song.mid";
    let services = Services {
        pick_open: Some(Box::new(|_, _| panic!("export opened the input file picker"))),
        pick_save: Some(Box::new(move |cmd, path| {
            assert_eq!(cmd, "file.export_midi");
            assert_eq!(path.extension().and_then(|ext| ext.to_str()), Some("mid"));
            Some(PathBuf::from(picked))
        })),
        ..Services::default()
    };
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, services);
    assert!(app.dialogs.open_for_command(&app.engine, "file.export_midi"));
    let mut h = harness(app);
    enter_on(&mut h, "Browse…");
    assert!(matches!(&h.state().dialogs.open, Some(Dialog::PathPrompt { path, .. }) if path == picked));
}

#[test]
fn enter_on_a_focused_browse_in_bounce_mix_does_not_bounce() {
    let picked = "picked/Mix.flac";
    let services = Services { pick_save: Some(Box::new(move |_, _| Some(PathBuf::from(picked)))), ..Services::default() };
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, services);
    menus::invoke_menu(&mut app, "file.bounce_mix", "File > Bounce Mix...");
    let mut h = harness(app);
    enter_on(&mut h, "Browse…");
    assert!(h.state().bounce.is_none(), "Enter on Browse started a bounce");
    assert!(matches!(&h.state().dialogs.open, Some(Dialog::Bounce { path, format, .. }) if path == picked && *format == EncodeFormat::Flac));
}

#[test]
fn browse_in_save_as_template_asks_where_to_save() {
    let picked = "picked/Mine.scraft";
    let pick_save: Box<dyn Fn(&str, &std::path::Path) -> Option<PathBuf>> =
        Box::new(move |purpose, _| (purpose == "session.save_template").then(|| PathBuf::from(picked)));
    // The app sets both pickers: a second Browse that opens files must not show up next to it.
    let pick_open: Box<dyn Fn(&str, &[&str]) -> Option<PathBuf>> = Box::new(|_, _| panic!("Save As Template opened a file to read"));
    let services = Services { pick_save: Some(pick_save), pick_open: Some(pick_open), ..Services::default() };
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, services);
    menus::invoke_menu(&mut app, "session.save_template", "File > Save As Template...");
    let mut h = harness(app);
    enter_on(&mut h, "Browse…");
    assert!(matches!(&h.state().dialogs.open, Some(Dialog::PathPrompt { path, .. }) if path == picked));
}

/// An export writes a file: its Browse asks where to save it, and not for a file to open.
#[test]
fn browse_in_an_export_asks_where_to_save() {
    for id in [
        "file.export_selected_tracks_as_session",
        "file.export_session_text",
        "file.export_sibelius",
        "file.print_score",
        "file.export_clip_groups",
        "track.save_preset",
    ] {
        let picked = "picked/Mine";
        let pick_save: Box<dyn Fn(&str, &std::path::Path) -> Option<PathBuf>> =
            Box::new(move |purpose, _| (purpose == id).then(|| PathBuf::from(picked)));
        let pick_open: Box<dyn Fn(&str, &[&str]) -> Option<PathBuf>> = Box::new(move |_, _| panic!("{id} asked for a file to open"));
        let services = Services { pick_save: Some(pick_save), pick_open: Some(pick_open), ..Services::default() };
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, services);
        assert!(app.dialogs.open_for_command(&app.engine, id), "{id}");
        let mut h = harness(app);
        enter_on(&mut h, "Browse…");
        assert!(matches!(&h.state().dialogs.open, Some(Dialog::PathPrompt { path, .. }) if path == picked), "{id}");
    }
}

#[test]
fn enter_on_a_focused_default_button_runs_its_action_once() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let tracks = app.engine.session().tracks.len();
    assert!(app.dialogs.open_for_command(&app.engine, "track.new"));
    let mut h = harness(app);
    enter_on(&mut h, "Create");
    assert_eq!(h.state().dialogs.open_name(), None);
    assert_eq!(h.state().engine.session().tracks.len(), tracks + 1);
}

#[test]
fn enter_on_a_focused_checkbox_toggles_it_and_keeps_the_dialog_open() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    menus::invoke_menu(&mut app, "file.score_setup", "File > Score Setup...");
    let mut h = harness(app);
    let Some(Dialog::ScoreSetup { show_track_names: before, .. }) = h.state().dialogs.open.clone() else { panic!("Score Setup did not open") };
    enter_on_widget(&mut h, Role::CheckBox, "Show track names");
    assert!(matches!(&h.state().dialogs.open, Some(Dialog::ScoreSetup { show_track_names, .. }) if *show_track_names != before));
}

#[test]
fn enter_on_a_focused_radio_button_picks_it_and_keeps_the_dialog_open() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    menus::invoke_menu(&mut app, "edit.fades_create", "Edit > Fades > Create...");
    let mut h = harness(app);
    assert_eq!(h.state().dialogs.open_name(), Some("fades"));
    enter_on_widget(&mut h, Role::RadioButton, "Linear");
    assert!(matches!(&h.state().dialogs.open, Some(Dialog::Fades { shape }) if shape == "linear"));
}

#[test]
fn enter_with_nothing_focused_presses_the_default_button() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    menus::invoke_menu(&mut app, "edit.fades_create", "Edit > Fades > Create...");
    let mut h = harness(app);
    assert_eq!(h.state().dialogs.open_name(), Some("fades"));
    h.event(Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
    assert_eq!(h.state().dialogs.open_name(), None);
}

#[test]
fn a_dialog_opened_while_a_window_button_has_the_focus_takes_enter() {
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let mut h = harness(app);
    h.get_all_by_role(Role::Button).next().expect("the window has a button").focus();
    h.run_steps(2);
    assert!(h.ctx.memory(|m| m.focused().is_some()));
    menus::invoke_menu(h.state_mut(), "edit.fades_create", "Edit > Fades > Create...");
    h.run_steps(2);
    assert_eq!(h.state().dialogs.open_name(), Some("fades"));
    h.event(Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
    assert_eq!(h.state().dialogs.open_name(), None, "Enter pressed Create");
}

#[test]
fn the_enter_that_opens_a_dialog_does_not_press_its_default_button() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    run_frame(&ctx, &mut app, vec![]);
    menus::invoke_menu(&mut app, "edit.fades_create", "Edit > Fades > Create...");
    run_frame(&ctx, &mut app, vec![enter_key(false), enter_up()]);
    assert_eq!(app.dialogs.open_name(), Some("fades"), "the opening Enter leaves the dialog open");
    run_frame(&ctx, &mut app, vec![enter_key(false)]);
    assert_eq!(app.dialogs.open_name(), None, "the next Enter presses Create");
}

/// Runs one frame of `app` with `events` and returns what it painted.
fn run_frame(ctx: &egui::Context, app: &mut SoundApp, events: Vec<Event>) -> Vec<ClippedShape> {
    let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))), events, ..Default::default() };
    let mut out = ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    out.shapes
}

fn enter_key(repeat: bool) -> Event {
    Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat, modifiers: Modifiers::NONE }
}

fn enter_up() -> Event {
    Event::Key { key: Key::Enter, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE }
}

#[test]
fn the_enter_that_replaces_an_open_dialog_does_not_press_the_new_default_button() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    menus::invoke_menu(&mut app, "setup.session", "Setup > Session");
    run_frame(&ctx, &mut app, vec![]);
    run_frame(&ctx, &mut app, vec![]);
    assert_eq!(app.dialogs.open_name(), Some("session"));
    menus::invoke_menu(&mut app, "edit.fades_create", "Edit > Fades > Create...");
    run_frame(&ctx, &mut app, vec![enter_key(false), enter_up()]);
    assert_eq!(app.dialogs.open_name(), Some("fades"), "the opening Enter leaves the new dialog open");
    run_frame(&ctx, &mut app, vec![enter_key(false)]);
    assert_eq!(app.dialogs.open_name(), None, "the next Enter presses Create");
}

#[test]
fn a_rename_dialog_that_replaces_an_open_dialog_ignores_the_enter_of_its_first_frame() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    menus::invoke_menu(&mut app, "setup.session", "Setup > Session");
    run_frame(&ctx, &mut app, vec![]);
    run_frame(&ctx, &mut app, vec![]);
    assert_eq!(app.dialogs.open_name(), Some("session"));
    let id = app.engine.session().tracks[0].id;
    app.dialogs.open_rename_track(id, "Renamed");
    run_frame(&ctx, &mut app, vec![enter_key(false), enter_up()]);
    assert_eq!(app.dialogs.open_name(), Some("rename_track"), "the first frame's Enter leaves the new dialog open");
}

/// The first Kick clip of `app`.
fn kick_clip(app: &SoundApp) -> soundcraft_model::ClipId {
    app.engine.session().track_by_name("Kick").unwrap().clips()[0].id
}

#[test]
fn clear_auto_rename_modify_group_and_save_changes_replacing_a_dialog_ignore_the_enter_of_their_first_frame() {
    type Open = fn(&mut SoundApp);
    let cases: [(&str, Open); 4] = [
        ("clear_clips", |app| {
            let clip = kick_clip(app);
            assert!(app.dialogs.open_clear(&app.engine, vec![clip], vec![]));
        }),
        ("auto_rename", |app| {
            let clip = kick_clip(app);
            assert!(app.dialogs.open_auto_rename(&app.engine, vec![clip]));
        }),
        ("modify_group", |app| {
            let track = app.engine.session().tracks[0].id.0;
            let group = app.run("track.group", json!({"tracks": [track], "name": "Drums"})).unwrap()["group"].as_u64().unwrap();
            assert!(app.dialogs.open_modify_group(&app.engine, GroupId(group)));
        }),
        ("save_changes", |app| {
            app.run("mix.mute", json!({"track": "Kick"})).unwrap();
            assert!(ask_to_save(app, "session.close", &json!({})));
        }),
    ];
    for (name, open) in cases {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let ctx = egui::Context::default();
        soundcraft_ui_egui::framework::install_headless(&ctx);
        menus::invoke_menu(&mut app, "setup.session", "Setup > Session");
        run_frame(&ctx, &mut app, vec![]);
        run_frame(&ctx, &mut app, vec![]);
        open(&mut app);
        run_frame(&ctx, &mut app, vec![enter_key(false), enter_up()]);
        assert_eq!(app.dialogs.open_name(), Some(name), "the first frame's Enter leaves the new dialog open");
    }
}

#[test]
fn a_tempo_change_dialog_that_replaces_an_open_dialog_ignores_the_enter_of_its_first_frame() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    // A dialog in SoundCraft's own window, which leaves the rulers behind it live.
    let clip = kick_clip(&app);
    assert!(app.dialogs.open_clear(&app.engine, vec![clip], vec![]));
    run_frame(&ctx, &mut app, vec![]);
    let shapes = run_frame(&ctx, &mut app, vec![]);
    assert_eq!(app.dialogs.open_name(), Some("clear_clips"));
    let [left, ..] = app.edit_layout.timeline;
    let y = shapes
        .iter()
        .find_map(|c| match &c.shape {
            Shape::Text(t) if t.galley.text() == "Tempo" && t.pos.x < left => Some(t.galley.rect.translate(t.pos.to_vec2()).center().y),
            _ => None,
        })
        .expect("the Tempo ruler's label");
    let at = pos2(left + 50.0, y);
    let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    for pressed in [true, false, true] {
        run_frame(&ctx, &mut app, vec![Event::PointerMoved(at), button(pressed)]);
    }
    run_frame(&ctx, &mut app, vec![button(false), enter_key(false), enter_up()]);
    assert_eq!(app.dialogs.open_name(), Some("tempo_change"), "the first frame's Enter leaves the new dialog open");
}

#[test]
fn a_held_enter_does_not_press_the_default_button_until_it_is_pressed_again() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    run_frame(&ctx, &mut app, vec![]);
    menus::invoke_menu(&mut app, "edit.fades_create", "Edit > Fades > Create...");
    run_frame(&ctx, &mut app, vec![enter_key(false)]);
    run_frame(&ctx, &mut app, vec![enter_key(true)]);
    run_frame(&ctx, &mut app, vec![enter_key(true)]);
    assert_eq!(app.dialogs.open_name(), Some("fades"), "the held Enter's repeats leave the dialog open");
    run_frame(&ctx, &mut app, vec![enter_up()]);
    run_frame(&ctx, &mut app, vec![enter_key(false)]);
    assert_eq!(app.dialogs.open_name(), None, "a new press of Enter presses Create");
}

#[test]
fn an_enter_held_through_opening_session_setup_presses_nothing() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    run_frame(&ctx, &mut app, vec![]);
    let before = app.engine.session().frame_rate;
    menus::invoke_menu(&mut app, "setup.session", "Setup > Session");
    run_frame(&ctx, &mut app, vec![enter_key(false)]);
    for _ in 0..3 {
        run_frame(&ctx, &mut app, vec![enter_key(true)]);
    }
    run_frame(&ctx, &mut app, vec![]);
    assert_eq!(app.dialogs.open_name(), Some("session"), "the held Enter's repeats press no OK and open nothing in its place");
    assert_eq!(app.engine.session().frame_rate, before, "nothing was applied");
}

#[test]
fn enter_on_a_focused_combo_box_opens_it_and_keeps_the_dialog_open() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    menus::invoke_menu(&mut app, "setup.session", "Setup > Session");
    let mut h = harness(app);
    assert_eq!(h.state().dialogs.open_name(), Some("session"));
    assert!(h.query_by_label("47.952").is_none());
    enter_on_widget(&mut h, Role::ComboBox, "Timecode Rate");
    assert_eq!(h.state().dialogs.open_name(), Some("session"));
    assert!(h.query_by_label("47.952").is_some(), "the Timecode Rate list is open");
}

/// A dialog that starts on Cancel stays open through the repeats of an Enter still held from what opened it, or from its
/// text field; a new press answers it.
fn a_held_enter_leaves_it_open(app: &mut SoundApp, name: &str) {
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    run_frame(&ctx, app, vec![enter_key(false)]);
    for _ in 0..3 {
        // Desktop windows deliver held key presses with `repeat: false`.
        run_frame(&ctx, app, vec![enter_key(false)]);
    }
    assert_eq!(app.dialogs.open_name(), Some(name), "the held Enter's repeats don't press Cancel");
    run_frame(&ctx, app, vec![enter_up()]);
    run_frame(&ctx, app, vec![enter_key(false)]);
    assert_eq!(app.dialogs.open_name(), None, "a new press of Enter presses Cancel");
}

#[test]
fn a_held_enter_leaves_dialogs_that_start_on_cancel_open() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("session.save_as", json!({"path": dir.path().join("Song.scraft")})).unwrap();
    app.run("track.new", json!({"kind": "audio"})).unwrap();
    let tracks = app.engine.session().tracks.len();

    menus::invoke_menu(&mut app, "session.revert", "File > Revert to Saved...");
    a_held_enter_leaves_it_open(&mut app, "save_changes");
    assert_eq!(app.engine.session().tracks.len(), tracks, "and keeps the changes");

    // A mix that would replace a file.
    let mix = dir.path().join("Mix.wav");
    std::fs::write(&mix, "an older mix").unwrap();
    menus::invoke_menu(&mut app, "file.bounce_mix", "File > Bounce Mix...");
    let Some(Dialog::Bounce { path, .. }) = &mut app.dialogs.open else { panic!("Bounce Mix is open") };
    *path = mix.to_string_lossy().into_owned();
    a_held_enter_leaves_it_open(&mut app, "bounce");
    assert_eq!(std::fs::read(&mix).unwrap(), b"an older mix");

    // A length that can't be used greys OK out, so Cancel has the focus.
    let clip = app.engine.session().tracks.iter().flat_map(|t| t.clips()).next().unwrap().id;
    app.run("edit.select", json!({"clips": [clip.0]})).unwrap();
    menus::invoke_menu(&mut app, "clip.loop", "Clip > Loop...");
    let Some(Dialog::Loop(fields)) = &mut app.dialogs.open else { panic!("Clip Looping is open") };
    (fields.by, fields.length) = (LoopBy::Length, "no length".into());
    a_held_enter_leaves_it_open(&mut app, "clip_looping");
}

/// With `ConfirmKeys`, Group is the only modal dialog whose focused OK still answers a repeated Enter; every other
/// modal dialog ignores a held key's repeats (#1978).
#[test]
fn a_held_enter_still_presses_the_group_dialogs_focused_ok() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let groups = app.engine.session().groups.len();
    app.run("edit.select", json!({"tracks": ["Kick"]})).unwrap();
    menus::invoke_menu(&mut app, "track.group", "Track > Group...");
    let mut h = harness(app);
    assert_eq!(h.state().dialogs.open_name(), Some("group"));
    // Enter goes down on a checkbox, which leaves the dialog open, and stays held while the focus moves to OK.
    h.get_by_role_and_label(Role::CheckBox, "Mix group").focus();
    h.run_steps(2);
    h.event(Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(1);
    assert_eq!(h.state().dialogs.open_name(), Some("group"), "Enter on a checkbox leaves the dialog open");
    h.get_by_role_and_label(Role::Button, "OK").focus();
    h.run_steps(2);
    h.event(Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: true, modifiers: Modifiers::NONE });
    h.run_steps(2);
    assert_eq!(h.state().dialogs.open_name(), None, "the repeated Enter pressed OK");
    assert_eq!(h.state().engine.session().groups.len(), groups + 1);
}

#[test]
fn file_new_starts_from_a_template_picked_by_keyboard() {
    let dir = std::env::temp_dir().join(format!("sc-ui-template-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("Band.scraft");
    let mut demo = soundcraft_engine::demo::demo_engine();
    demo.execute("session.save_template", &json!({"path": file.to_string_lossy()})).unwrap();
    let tracks: Vec<String> = demo.session().tracks.iter().map(|t| t.name.clone()).collect();

    let picked = file.clone();
    let services = Services { pick_open: Some(Box::new(move |_, _| Some(picked.clone()))), ..Services::default() };
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, services);
    menus::invoke_menu(&mut app, "session.new", "File > New...");
    let mut h = harness(app);
    // A live region says what the rate and demo choices do, and changes when a template is picked.
    let status = |h: &Harness<'_, SoundApp>, words: &str| {
        let node = h.get_by_role_and_label(Role::Status, words);
        assert_eq!(egui_kittest::kittest::NodeT::accesskit_node(&node).live(), egui::accesskit::Live::Polite);
    };
    status(&h, "No template: a blank session at the sample rate chosen.");
    enter_on(&mut h, "Browse…");
    assert!(matches!(&h.state().dialogs.open, Some(Dialog::NewSession { template, .. }) if *template == file.to_string_lossy()));
    status(&h, "The template's tracks, routing and settings, with no clips, at the template's sample rate.");
    enter_on(&mut h, "Create");
    assert_eq!(h.state().dialogs.open_name(), None);
    let s = h.state().engine.session();
    assert_eq!(s.tracks.iter().map(|t| t.name.clone()).collect::<Vec<_>>(), tracks);
    assert!(s.tracks.iter().all(|t| t.clips().is_empty()), "no clips");
    assert!(h.state().engine.path.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn file_new_lists_the_templates_folder_and_starts_from_the_one_picked_with_the_arrow_keys() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let file = dir.join("Hard Techno.scraft");
    let mut maker = soundcraft_engine::Engine::default();
    maker.execute("event.tempo", &json!({"bpm": 150.0, "at": 0})).unwrap();
    maker.execute("track.new", &json!({"name": "HT Drums", "kind": "instrument"})).unwrap();
    maker.execute("session.save_template", &json!({"path": file.to_string_lossy()})).unwrap();

    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.dialogs.template_dir = Some(dir.clone());
    menus::invoke_menu(&mut app, "session.new", "File > New...");
    let mut h = harness(app);
    until_templates_read(&mut h);
    // Blank, Demo, then the folder's template: the arrows move two down from Blank, Enter picks.
    assert!(h.query_by_label_contains("150  Hard Techno").is_some(), "the template is listed, tempo first");
    h.get_by_role_and_label(Role::RadioButton, "Blank session").focus();
    h.run_steps(2);
    for key in [Key::ArrowDown, Key::ArrowDown, Key::Enter] {
        h.event(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
        h.run_steps(1);
        h.event(Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE });
        h.run_steps(2);
    }
    assert!(matches!(&h.state().dialogs.open, Some(Dialog::NewSession { template, .. }) if *template == file.to_string_lossy()));
    // What the template starts is said as the pick changes.
    let said: Vec<String> = h.query_all_by_role(Role::Status).filter_map(|n| egui_kittest::kittest::NodeT::accesskit_node(&n).label()).collect();
    assert!(said.iter().any(|l| l.starts_with("Hard Techno:") && l.contains("150 BPM")), "{said:?}");
    enter_on(&mut h, "Create");
    assert_eq!(h.state().dialogs.open_name(), None);
    assert!(h.state().engine.session().track_by_name("HT Drums").is_some(), "the picked template's tracks");
}

#[test]
fn file_new_says_why_the_templates_folder_cannot_be_read_instead_of_calling_it_empty() {
    // A file where the folder should be cannot be listed on any platform, whoever runs the test.
    let tmp = tempfile::tempdir().unwrap();
    let not_a_folder = tmp.path().join("Templates");
    std::fs::write(&not_a_folder, b"not a folder").unwrap();
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.dialogs.template_dir = Some(not_a_folder.clone());
    menus::invoke_menu(&mut app, "session.new", "File > New...");
    let mut h = harness(app);
    until_templates_read(&mut h);
    assert!(h.query_by_label_contains("are listed here").is_none(), "not the empty-library hint");
    assert!(h.query_by_label_contains(&not_a_folder.to_string_lossy()).is_some(), "the failure is shown");
}

#[test]
fn file_new_opens_at_once_and_a_late_template_list_reaches_only_its_own_form() {
    // Each listing waits until the test lets it go, as a large library or a slow drive would.
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let wait = std::sync::Mutex::new(wait);
    let read = std::sync::Arc::new(AtomicUsize::new(0));
    let counted = read.clone();
    let list = std::sync::Arc::new(move |_: &str| {
        let _ = wait.lock().unwrap().recv();
        counted.fetch_add(1, Ordering::SeqCst);
        Ok(vec![json!({"path": "Late.scraft", "name": "Late", "bpm": 99.0, "meter": "4/4", "sample_rate": 48_000, "tracks": [], "busses": []})])
    });
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services { list_templates: Some(list.clone()), ..Services::default() });
    // Each reading thread holds a clone of `list` until it has published its result: back at this count, none runs.
    let idle = std::sync::Arc::strong_count(&list);
    // Lets the next listing go and runs the app once that listing is published, or fails after a deadline.
    let release = |h: &mut Harness<'_, SoundApp>, n: usize| {
        go.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while read.load(Ordering::SeqCst) < n || std::sync::Arc::strong_count(&list) > idle {
            assert!(std::time::Instant::now() < deadline, "template listing {n} was not published in time");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        h.run_steps(5);
    };
    app.dialogs.template_dir = Some(PathBuf::from("Templates"));
    menus::invoke_menu(&mut app, "session.new", "File > New...");
    let mut h = harness(app);
    let late = |h: &Harness<'_, SoundApp>| h.query_by_label_contains("99  Late").is_some();

    // The form is up while the folder is still being read, and Blank creates a session at once.
    assert!(h.query_by_label_contains(READING).is_some(), "it says the folder is being read");
    assert!(h.query_by_label("Blank session").is_some() && !late(&h));
    enter_on(&mut h, "Create");
    assert_eq!(h.state().dialogs.open_name(), None, "Create did not wait for the list");
    release(&mut h, 1);
    assert_eq!(h.state().dialogs.open_name(), None, "the late list opened nothing");

    // A form replaced while its list is read: the late list does not show in the one in its place.
    menus::invoke_menu(h.state_mut(), "session.new", "File > New...");
    h.run_steps(3);
    menus::invoke_menu(h.state_mut(), "setup.session", "Setup > Session");
    h.run_steps(3);
    release(&mut h, 2);
    assert!(matches!(h.state().dialogs.open, Some(Dialog::Session { .. })));
    assert!(!late(&h) && h.query_by_label_contains(READING).is_none(), "Session Setup shows no templates");

    // A New Session of its own gets its list once it is read.
    menus::invoke_menu(h.state_mut(), "session.new", "File > New...");
    h.run_steps(3);
    assert!(h.query_by_label_contains(READING).is_some() && !late(&h));
    release(&mut h, 3);
    until_templates_read(&mut h);
    assert!(late(&h), "the list comes in once read");
}

#[test]
fn a_template_that_cannot_be_used_keeps_the_new_session_form_open() {
    let missing = std::env::temp_dir().join(format!("sc-ui-template-missing-{}", std::process::id())).join("Gone.scraft");
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let tracks = app.engine.session().tracks.len();
    let template = missing.to_string_lossy().into_owned();
    app.dialogs.open = Some(Dialog::NewSession { name: "Song B".into(), sample_rate: 48_000, demo: false, template: template.clone() });
    let mut h = harness(app);
    enter_on(&mut h, "Create");
    // The form stays with what was typed, says why in its live region, and the open session is untouched.
    assert!(
        matches!(&h.state().dialogs.open, Some(Dialog::NewSession { name, template: t, .. }) if name == "Song B" && *t == template),
        "{:?}",
        h.state().dialogs.open
    );
    let error = template_error(&h).expect("the status line says why");
    let node = h.get_by_role_and_label(Role::Status, &error);
    assert_eq!(egui_kittest::kittest::NodeT::accesskit_node(&node).live(), egui::accesskit::Live::Polite);
    assert_eq!(h.state().engine.session().tracks.len(), tracks);
}

/// The New Session status line, when it says why a template can't be used.
fn template_error(h: &Harness<'_, SoundApp>) -> Option<String> {
    h.query_all_by_role(Role::Status)
        .filter_map(|n| egui_kittest::kittest::NodeT::accesskit_node(&n).label())
        .find(|l| l.contains("cannot use the template"))
}

#[test]
fn the_new_session_status_gives_the_demo_its_own_rate() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.dialogs.open = Some(Dialog::NewSession { name: "Untitled".into(), sample_rate: 44_100, demo: false, template: String::new() });
    let mut h = harness(app);
    let status = |h: &Harness<'_, SoundApp>| {
        let all: Vec<String> = h.query_all_by_role(Role::Status).filter_map(|n| egui_kittest::kittest::NodeT::accesskit_node(&n).label()).collect();
        all.into_iter().find(|l| l.contains("template") || l.contains("demo")).unwrap_or_default()
    };
    let blank = status(&h);
    enter_on_widget(&mut h, Role::CheckBox, "Start from the demo session");
    let demo = status(&h);
    assert_ne!(demo, blank, "checking the demo changes what the status says");
    let rate = soundcraft_engine::demo::SAMPLE_RATE.hz().to_string();
    assert!(demo.contains(&rate) && !demo.contains("chosen"), "the demo's own rate, not the one chosen: {demo}");
}

/// A picked file whose name is not valid Unicode leaves the Template field as it was and says why in the live region:
/// a lossy rendering of the name would point Create at another file.
#[test]
fn browse_refuses_a_template_name_that_is_not_unicode() {
    #[cfg(unix)]
    let name: std::ffi::OsString = <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"Band\xff.scraft").to_os_string();
    #[cfg(windows)]
    let name: std::ffi::OsString = std::os::windows::ffi::OsStringExt::from_wide(&[0x42, 0xD800, 0x2E, 0x73]);
    #[cfg(not(any(unix, windows)))]
    return;
    let picked = std::env::temp_dir().join(name);
    let services = Services { pick_open: Some(Box::new(move |_, _| Some(picked.clone()))), ..Services::default() };
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, services);
    menus::invoke_menu(&mut app, "session.new", "File > New...");
    let mut h = harness(app);
    enter_on(&mut h, "Browse…");
    assert!(matches!(&h.state().dialogs.open, Some(Dialog::NewSession { template, .. }) if template.is_empty()), "the field is unchanged");
    assert!(
        h.query_by(|n| n.role() == Role::Status && n.label().is_some_and(|l| l.contains("not valid Unicode"))).is_some(),
        "the live region says why"
    );
}

/// After a template fails, the form stays open; an Enter still held from that press repeats into it and must not
/// submit again, even once the template is there, whether Create or a text field has the focus. A fresh Enter does.
#[test]
fn a_held_enter_does_not_create_again_after_a_template_fails() {
    held_enter_after_a_failed_template("create", |h| h.get_by_role_and_label(Role::Button, "Create").focus());
    // The Name field has the focus as the form opens; the Template field is where a wrong path gets fixed.
    held_enter_after_a_failed_template("name", |h| h.get_by_role_and_label(Role::TextInput, "Name").focus());
    held_enter_after_a_failed_template("template", |h| h.get_by_role_and_label(Role::TextInput, "Template").focus());
}

/// A fresh Enter on a missing template, with `focus` given the keyboard first, then auto-repeats of that Enter once the
/// template exists: one attempt, the form kept, and a session only from a deliberate press after the release.
fn held_enter_after_a_failed_template(tag: &str, focus: impl Fn(&mut Harness<'static, SoundApp>)) {
    let dir = std::env::temp_dir().join(format!("sc-ui-template-held-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("Later.scraft");
    let template = path.to_string_lossy().into_owned();
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.dialogs.open = Some(Dialog::NewSession { name: "Song C".into(), sample_rate: 48_000, demo: false, template: template.clone() });
    let mut h = harness(app);
    focus(&mut h);
    h.run_steps(2);
    h.event(enter_key(false));
    h.run_steps(2);
    assert!(template_error(&h).is_some(), "{tag}: the missing template is refused: {:?}", h.state().dialogs.open);
    // The template turns up while Enter is still held.
    std::fs::create_dir_all(&dir).unwrap();
    h.state_mut().run("session.save_template", json!({"path": template})).unwrap();
    for _ in 0..3 {
        h.event(enter_key(true));
        h.run_steps(2);
    }
    assert!(h.state().dialogs.open.is_some(), "{tag}: a repeated Enter leaves the form open");
    assert_ne!(h.state().engine.session().name, "Song C", "{tag}: a repeated Enter makes no session");
    h.event(enter_up());
    h.run_steps(1);
    h.event(enter_key(false));
    h.run_steps(2);
    assert_eq!(h.state().engine.session().name, "Song C", "{tag}: a fresh Enter makes it");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The key that answers a dialog does nothing in the session behind it while it is still held: Enter opens no New Memory
/// Location, Space starts no playback and Escape closes no tool window.
#[test]
fn a_key_held_on_after_it_answered_a_dialog_does_nothing_behind_it() {
    for key in [Key::Enter, Key::Space, Key::Escape] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.run("window.beat_detective", json!({})).unwrap();
        let kick = app.engine.session().track_by_name("Kick").unwrap().id;
        assert!(app.dialogs.open_delete_tracks(&app.engine, vec![kick]));
        let mut h = harness(app);
        let press = |h: &mut Harness<'_, SoundApp>, pressed| {
            h.event(Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE });
            h.run_steps(3);
        };
        let behind =
            |h: &Harness<'_, SoundApp>| (h.state().dialogs.open_name(), h.state().is_playing(), h.query_by_label("Capture Selection").is_some());
        for _ in 0..4 {
            press(&mut h, true);
            assert_eq!(behind(&h), (None, false, true), "a held {key:?} only answers the dialog");
        }
        assert_eq!(h.state().engine.session().track(kick).is_some(), key == Key::Escape, "{key:?} answers the dialog");
        press(&mut h, false);
        press(&mut h, true);
        assert_ne!(behind(&h), (None, false, true), "a new press of {key:?} is the session's");
    }
}
