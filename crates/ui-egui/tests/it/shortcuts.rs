use egui::os::OperatingSystem;
use egui::{Key, Modifiers};
use serde_json::json;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp, shortcuts};

fn press(ctx: &egui::Context, app: &mut SoundApp, key: Key, modifiers: Modifiers) {
    let events = [true, false].map(|pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }).to_vec();
    ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| shortcuts::handle(app, ui.ctx())).textures_delta.clear();
}

#[test]
fn ctrl_shift_arrows_nudge_the_selected_clip_gain() {
    let pc_ctrl = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
    for (os, ctrl) in [(OperatingSystem::Mac, Modifiers::CTRL), (OperatingSystem::Windows, pc_ctrl), (OperatingSystem::Nix, pc_ctrl)] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let kick = app.engine.session().track_by_name("Kick").unwrap().clips()[0].id;
        app.engine.execute("edit.select", &json!({"clips": [kick.0]})).unwrap();
        let ctx = egui::Context::default();
        ctx.set_os(os);
        let ctrl_shift = Modifiers { shift: true, ..ctrl };
        press(&ctx, &mut app, Key::ArrowUp, ctrl_shift);
        press(&ctx, &mut app, Key::ArrowUp, ctrl_shift);
        press(&ctx, &mut app, Key::ArrowDown, ctrl_shift);
        assert_eq!(app.engine.session().find_clip(kick).unwrap().1.gain_db, 1.0, "{os:?}");
    }
}

fn type_in_app(ctx: &egui::Context, app: &mut SoundApp, keys: &[(Key, Modifiers)]) {
    let events = keys
        .iter()
        .flat_map(|&(key, modifiers)| [true, false].map(|pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }))
        .collect();
    ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    })
    .textures_delta
    .clear();
}

#[test]
fn tab_leaves_the_keys_to_the_shortcuts() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    for _ in 0..3 {
        type_in_app(&ctx, &mut app, &[]);
    }
    app.run("edit.select", json!({"tracks": ["Kick"], "start": 0})).unwrap();
    let view = Some(soundcraft_ui_egui::framework::session_view_id(true));
    for tab in [Modifiers::NONE, Modifiers::SHIFT] {
        type_in_app(&ctx, &mut app, &[(Key::Tab, tab)]);
        assert_eq!(ctx.memory(|m| m.focused()), view, "{tab:?}");
        let zoom = app.engine.session().edit.zoom.samples_per_px;
        type_in_app(&ctx, &mut app, &[(Key::T, Modifiers::NONE)]);
        assert_eq!(app.engine.session().edit.zoom.samples_per_px, zoom / 2.0, "{tab:?}");
        type_in_app(&ctx, &mut app, &[(Key::R, Modifiers::NONE)]);
        assert_eq!(app.engine.session().edit.zoom.samples_per_px, zoom, "{tab:?}");
    }
}

#[test]
fn bare_plus_and_minus_nudge_the_selected_clip_in_edit() {
    // A laptop keyboard has no dedicated "+": typing it needs Shift, which is already claimed by
    // the Grid-value shortcut (#125 above). So nudge must fire on the bare, unshifted key the "+"
    // symbol sits on, same as "-" already does; `Key::Plus` stays bound too for a keyboard (e.g. a
    // numpad) that does send it on its own.
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().clips()[0].id;
    app.engine.execute("edit.select", &json!({"clips": [kick.0]})).unwrap();
    let ctx = egui::Context::default();
    let start = |app: &SoundApp| app.engine.session().find_clip(kick).unwrap().1.start;
    let original = start(&app);

    press(&ctx, &mut app, Key::Minus, Modifiers::NONE);
    let after_minus = start(&app);
    assert!(after_minus < original, "bare Minus must nudge left");

    press(&ctx, &mut app, Key::Equals, Modifiers::NONE);
    assert_eq!(start(&app), original, "bare Equals must nudge back right, same step as Minus");

    press(&ctx, &mut app, Key::Plus, Modifiers::NONE);
    assert!(start(&app) > original, "Key::Plus (e.g. a numpad +) must still nudge right");

    // Shift+Equals is the pre-existing, separate Grid-value shortcut: it must not also nudge.
    let before_shift = start(&app);
    let grid = app.engine.session().edit.grid;
    press(&ctx, &mut app, Key::Equals, Modifiers::SHIFT);
    assert_eq!(start(&app), before_shift, "Shift+Equals steps the Grid value, not the clip");
    assert_ne!(app.engine.session().edit.grid, grid, "Shift+Equals must still step the Grid value");

    // Alt+Equals is the registered `window.event_list` shortcut: it must not also nudge.
    let before_alt = start(&app);
    assert!(!app.ui.show_event_list);
    press(&ctx, &mut app, Key::Equals, Modifiers::ALT);
    assert_eq!(start(&app), before_alt, "Alt+Equals opens the MIDI Event List, not a nudge");
    assert!(app.ui.show_event_list, "Alt+Equals must still open the MIDI Event List");
}

#[test]
fn cmd_equals_toggles_mix_and_edit_without_zooming() {
    let mac_cmd = Modifiers { mac_cmd: true, command: true, ..Modifiers::NONE };
    let pc_ctrl = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
    for (os, cmd) in [(OperatingSystem::Mac, mac_cmd), (OperatingSystem::Windows, pc_ctrl), (OperatingSystem::Nix, pc_ctrl)] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let ctx = egui::Context::default();
        ctx.set_os(os);
        ctx.set_zoom_factor(1.25);
        press(&ctx, &mut app, Key::Equals, cmd);
        assert_eq!(app.ui.window, MainWindow::Mix, "{os:?}");
        press(&ctx, &mut app, Key::Equals, cmd);
        press(&ctx, &mut app, Key::Num0, cmd);
        press(&ctx, &mut app, Key::Minus, cmd);
        ctx.run_ui(egui::RawInput::default(), |_| {}).textures_delta.clear();
        assert_eq!(app.ui.window, MainWindow::Edit, "{os:?}");
        assert_eq!(ctx.zoom_factor(), 1.25, "{os:?}");
    }
}

/// One full app frame on a 1600×1000 screen.
fn app_frame(ctx: &egui::Context, app: &mut SoundApp, events: Vec<egui::Event>) {
    let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 1000.0)));
    ctx.run_ui(egui::RawInput { screen_rect, events, ..Default::default() }, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    })
    .textures_delta
    .clear();
}

fn arrow(key: Key) -> Vec<egui::Event> {
    key_press(key, Modifiers::NONE)
}

fn key_press(key: Key, modifiers: Modifiers) -> Vec<egui::Event> {
    [true, false].map(|pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }).to_vec()
}

/// Where `at` is drawn in the Edit window's timeline, and the timeline's middle (#1376).
fn x_and_middle(app: &SoundApp, at: i64) -> (f32, f32) {
    let tl = soundcraft_ui_egui::edit_window::rect(app.edit_layout.timeline);
    (soundcraft_ui_egui::edit_window::x_of(app.engine.session(), tl, at), tl.center().x)
}

/// With locators never set, Left/Right centre the Edit window on the edit selection's edges.
#[test]
fn left_and_right_arrows_centre_the_edit_window_on_the_selected_clip() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    let (clip_id, clip) = app.engine.session().tracks.iter().flat_map(|t| t.clips()).find(|c| c.start > 100_000).map(|c| (c.id, c.range())).unwrap();
    app.run("view.zoom_set", json!({"samples_per_px": 10.0})).unwrap();
    app.run("view.scroll", json!({"to": 0})).unwrap();
    for _ in 0..3 {
        app_frame(&ctx, &mut app, vec![]);
    }
    app.run("edit.select", json!({"clips": [clip_id.0]})).unwrap();
    assert!(x_and_middle(&app, clip.start).0 > app.edit_layout.timeline[2], "the clip starts off-screen");

    app_frame(&ctx, &mut app, arrow(Key::ArrowLeft));
    let (x, middle) = x_and_middle(&app, clip.start);
    assert!((x - middle).abs() < 1.0, "Left: the clip start at {x}, the middle at {middle}");
    app_frame(&ctx, &mut app, arrow(Key::ArrowRight));
    let (x, middle) = x_and_middle(&app, clip.end);
    assert!((x - middle).abs() < 1.0, "Right: the clip end at {x}, the middle at {middle}");

    // An insertion point alone leaves the view where it is.
    app.run("edit.select", json!({"start": clip.start})).unwrap();
    let scroll = app.engine.session().edit.zoom.scroll;
    app_frame(&ctx, &mut app, arrow(Key::ArrowLeft));
    app_frame(&ctx, &mut app, arrow(Key::ArrowRight));
    assert_eq!(app.engine.session().edit.zoom.scroll, scroll);
}

/// #1969: Left/Right centre the Edit window on the left/right locator, wherever the edit selection is.
#[test]
fn left_and_right_arrows_centre_the_edit_window_on_the_locators() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    let clip = app.engine.session().tracks.iter().flat_map(|t| t.clips()).find(|c| c.start > 100_000).map(|c| c.range()).unwrap();
    app.run("view.zoom_set", json!({"samples_per_px": 10.0})).unwrap();
    app.run("view.scroll", json!({"to": 0})).unwrap();
    for _ in 0..3 {
        app_frame(&ctx, &mut app, vec![]);
    }
    for (at, id) in [(clip.start, "edit.left_locator_at_playhead"), (clip.end, "edit.right_locator_at_playhead")] {
        app.run("edit.select", json!({"start": at})).unwrap();
        app.run(id, json!({})).unwrap();
    }
    app.run("edit.select", json!({"start": 0})).unwrap();
    assert!(x_and_middle(&app, clip.start).0 > app.edit_layout.timeline[2], "L starts off-screen");

    app_frame(&ctx, &mut app, arrow(Key::ArrowLeft));
    let (x, middle) = x_and_middle(&app, clip.start);
    assert!((x - middle).abs() < 1.0, "Left: L at {x}, the middle at {middle}");
    app_frame(&ctx, &mut app, arrow(Key::ArrowRight));
    let (x, middle) = x_and_middle(&app, clip.end);
    assert!((x - middle).abs() < 1.0, "Right: R at {x}, the middle at {middle}");
}

/// Selects `start` to `end` with the left and right locators on its edges, where Left/Right then centre (#1969).
fn select_between_locators(app: &mut SoundApp, start: i64, end: i64) {
    for (at, id) in [(start, "edit.left_locator_at_playhead"), (end, "edit.right_locator_at_playhead")] {
        app.run("edit.select", json!({"start": at})).unwrap();
        app.run(id, json!({})).unwrap();
    }
    app.run("edit.select", json!({"start": start, "end": end})).unwrap();
}

#[test]
fn keyboard_zoom_keeps_the_centred_selection_edge_in_place() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    for _ in 0..3 {
        app_frame(&ctx, &mut app, vec![]);
    }

    let (start, end) = (100_000, 200_000);
    select_between_locators(&mut app, start, end);
    for (edge, endpoint) in [(Key::ArrowRight, end), (Key::ArrowLeft, start)] {
        let cmd = Modifiers::COMMAND;
        for (zoom_key, modifiers, zoom_in) in
            [(Key::T, Modifiers::NONE, true), (Key::R, Modifiers::NONE, false), (Key::CloseBracket, cmd, true), (Key::OpenBracket, cmd, false)]
        {
            app.run("view.zoom_set", json!({"samples_per_px": 10.0})).unwrap();
            app_frame(&ctx, &mut app, arrow(edge));
            let (before_x, middle) = x_and_middle(&app, endpoint);
            assert!((before_x - middle).abs() < 1.0, "{edge:?}: endpoint at {before_x}, middle at {middle}");
            if edge == Key::ArrowRight {
                assert!(x_and_middle(&app, start).0 < app.edit_layout.timeline[0]);
            }
            let before_zoom = app.engine.session().edit.zoom.samples_per_px;

            let mut events = key_press(zoom_key, modifiers);
            let steps = if edge == Key::ArrowRight {
                // A second key-down before release arrives as a host auto-repeat.
                events.insert(1, events[0].clone());
                2
            } else {
                1
            };
            app_frame(&ctx, &mut app, events);

            let after_zoom = app.engine.session().edit.zoom.samples_per_px;
            let step_factor: f64 = if zoom_in { 0.5 } else { 2.0 };
            assert_eq!(after_zoom, before_zoom * step_factor.powi(steps));
            let (after_x, _) = x_and_middle(&app, endpoint);
            assert!((after_x - before_x).abs() < 1.0, "{edge:?} then {zoom_key:?}: endpoint moved from {before_x} to {after_x}");
        }
    }
}

/// #1969: keyboard zoom keeps the locator that Left/Right brought to the middle there, also when the
/// edit selection is somewhere else.
#[test]
fn keyboard_zoom_keeps_a_centred_locator_away_from_the_selection_in_place() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    for _ in 0..3 {
        app_frame(&ctx, &mut app, vec![]);
    }
    let (l, r) = (100_000, 200_000);
    for (at, id) in [(l, "edit.left_locator_at_playhead"), (r, "edit.right_locator_at_playhead")] {
        app.run("edit.select", json!({"start": at})).unwrap();
        app.run(id, json!({})).unwrap();
    }
    app.run("edit.select", json!({"start": 0})).unwrap();

    for (arrow_key, locator) in [(Key::ArrowLeft, l), (Key::ArrowRight, r)] {
        for zoom_key in [Key::T, Key::R] {
            app.run("view.zoom_set", json!({"samples_per_px": 10.0})).unwrap();
            app_frame(&ctx, &mut app, arrow(arrow_key));
            let (before_x, middle) = x_and_middle(&app, locator);
            assert!((before_x - middle).abs() < 1.0, "{arrow_key:?}: locator at {before_x}, middle at {middle}");
            app_frame(&ctx, &mut app, arrow(zoom_key));
            assert_ne!(app.engine.session().edit.zoom.samples_per_px, 10.0, "{zoom_key:?} zooms");
            let (after_x, _) = x_and_middle(&app, locator);
            assert!((after_x - before_x).abs() < 1.0, "{arrow_key:?} then {zoom_key:?}: locator moved from {before_x} to {after_x}");
        }
    }
}

/// A locator that is only still in the middle (Down set it at the centred insertion point, or Left/Right centred it
/// before a click) does not hold the view once another insertion point is placed in view: zoom brings that to the middle.
#[test]
fn keyboard_zoom_centres_a_newly_placed_insertion_point_beside_a_locator_in_the_middle() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    for _ in 0..3 {
        app_frame(&ctx, &mut app, vec![]);
    }
    let (at, clicked) = (100_000, 102_000);
    for (zoom_key, via_arrow) in [(Key::T, false), (Key::R, false), (Key::T, true), (Key::R, true)] {
        app.run("view.zoom_set", json!({"samples_per_px": 10.0})).unwrap();
        app.run("edit.select", json!({"start": at})).unwrap();
        app.run("edit.left_locator_at_playhead", json!({})).unwrap();
        if via_arrow {
            app_frame(&ctx, &mut app, arrow(Key::ArrowLeft));
        } else {
            app.run("view.zoom_in", json!({"width_px": app.edit_layout.timeline[2] - app.edit_layout.timeline[0]})).unwrap();
        }
        let (x, middle) = x_and_middle(&app, at);
        assert!((x - middle).abs() < 1.0, "the locator starts in the middle");
        // Another spot in view, picked without scrolling.
        app.run("edit.select", json!({"start": clicked})).unwrap();
        app_frame(&ctx, &mut app, arrow(zoom_key));
        let (x, middle) = x_and_middle(&app, clicked);
        assert!((x - middle).abs() < 1.0, "{zoom_key:?}, Left pressed: {via_arrow}: the new insertion point at {x}, the middle at {middle}");
    }
}

#[test]
fn held_r_keeps_the_selection_end_centred_with_a_fractional_timeline_width() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.window = MainWindow::Edit;
    app.edit_layout.timeline = [0.0, 0.0, 2680.45, 100.0];
    let ctx = egui::Context::default();
    let (start, end) = (100_000, 1_000_000);
    select_between_locators(&mut app, start, end);
    app.run("view.zoom_set", json!({"samples_per_px": 10.0})).unwrap();
    press(&ctx, &mut app, Key::ArrowRight, Modifiers::NONE);
    let before_zoom = app.engine.session().edit.zoom.samples_per_px;
    let (before, middle) = x_and_middle(&app, end);
    assert!((before - middle).abs() < 1.0);
    assert!(x_and_middle(&app, start).0 < app.edit_layout.timeline[0]);

    // A first press and three host repeats arrive before the key is released.
    let mut events = arrow(Key::R);
    let down = events[0].clone();
    for _ in 0..3 {
        events.insert(1, down.clone());
    }
    ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| shortcuts::handle(&mut app, ui.ctx())).textures_delta.clear();

    // The press and its three repeats each zoom out one step.
    let steps = 4;
    assert_eq!(app.engine.session().edit.zoom.samples_per_px, before_zoom * 2.0_f64.powi(steps));
    let (after, middle) = x_and_middle(&app, end);
    assert!((after - middle).abs() < 1.0, "selection end at {after}, midpoint at {middle}");
}

/// Over the piano roll the arrows move the selected note and leave the Edit window's view alone.
#[test]
fn the_piano_roll_keeps_the_plain_arrows() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.show_midi_editor = true;
    app.run("edit.select", json!({"tracks": ["Keys"], "start": 0, "end": 480_000})).unwrap();
    app.run("view.zoom_set", json!({"samples_per_px": 10.0})).unwrap();
    app.run("view.scroll", json!({"to": 1_000_000})).unwrap();
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    for _ in 0..6 {
        app_frame(&ctx, &mut app, vec![]);
    }
    let body = ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::unique("soundcraft-midi-body"))).unwrap();
    app_frame(&ctx, &mut app, vec![egui::Event::PointerMoved(body.center())]);
    app.midi.selected = vec![0];
    let note_start = |app: &SoundApp| {
        let clip = soundcraft_ui_egui::midi_editor::target_clip(app).unwrap();
        match &app.engine.session().find_clip(clip).unwrap().1.content {
            soundcraft_model::ClipContent::Midi { sequence } => sequence.notes[app.midi.selected[0]].start,
            _ => panic!("not a MIDI clip"),
        }
    };
    let (before, scroll) = (note_start(&app), app.engine.session().edit.zoom.scroll);
    app_frame(&ctx, &mut app, arrow(Key::ArrowRight));
    assert!(note_start(&app) > before, "the note moved right");
    assert_eq!(app.engine.session().edit.zoom.scroll, scroll, "the Edit window kept its view");
}

/// The MIDI editor open behind another tab has no piano roll on screen: the panel in front of it takes no
/// arrows, so they centre the Edit window on the locators there as anywhere else.
#[test]
fn a_midi_editor_behind_another_tab_leaves_the_arrows_to_the_edit_window() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.show_midi_editor = true;
    let (clip_id, clip) = app.engine.session().tracks.iter().flat_map(|t| t.clips()).find(|c| c.start > 100_000).map(|c| (c.id, c.range())).unwrap();
    app.run("view.zoom_set", json!({"samples_per_px": 10.0})).unwrap();
    app.run("view.scroll", json!({"to": 0})).unwrap();
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    for _ in 0..6 {
        app_frame(&ctx, &mut app, vec![]);
    }
    let body = ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::unique("soundcraft-midi-body"))).unwrap();
    app.run("ui.dock", json!({"operation": "open", "panel": "history"})).unwrap();
    app.run("ui.dock", json!({"operation": "move", "panel": "history", "target": "midi", "zone": "tab"})).unwrap();
    for _ in 0..3 {
        app_frame(&ctx, &mut app, vec![]);
    }
    assert!(app.ui.show_midi_editor, "the MIDI editor is still open");
    assert_ne!(app.ui.docking.layout().panel_state(&soundcraft_ui_egui::docking::Panel::Midi), craft_behavior::dock::PanelState::Front);
    app_frame(&ctx, &mut app, vec![egui::Event::PointerMoved(body.center())]);
    // L at the clip's start (#1969: Left centres on L), and the clip selected as before.
    app.run("edit.select", json!({"start": clip.start})).unwrap();
    app.run("edit.left_locator_at_playhead", json!({})).unwrap();
    app.run("edit.select", json!({"clips": [clip_id.0]})).unwrap();

    app_frame(&ctx, &mut app, arrow(Key::ArrowLeft));
    let (x, middle) = x_and_middle(&app, clip.start);
    assert!((x - middle).abs() < 1.0, "Left: L at {x}, the middle at {middle}");
}

/// #1627: the MIDI editor open behind another tab isn't drawn, so its key handler doesn't run and
/// its notes aren't on screen. Delete there clears the Edit selection, as it does elsewhere in the
/// Edit window, instead of doing nothing; in front, the editor still takes the key for its notes.
#[test]
fn delete_with_the_midi_editor_behind_another_tab_clears_the_edit_selection() {
    let clips = |app: &SoundApp| app.engine.session().track_by_name("Keys").and_then(|t| t.playlist()).map_or(0, |p| p.clips.len());
    let clip_ids = |app: &SoundApp| -> Vec<_> {
        app.engine.session().track_by_name("Keys").and_then(|t| t.playlist()).map(|p| p.clips.iter().map(|c| c.id).collect()).unwrap_or_default()
    };
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.show_midi_editor = true;
    let end: i64 = 48_000 * 600;
    app.run("edit.select", json!({"tracks": ["Keys"], "start": 0, "end": end})).unwrap();
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    for _ in 0..6 {
        app_frame(&ctx, &mut app, vec![]);
    }
    app.run("ui.dock", json!({"operation": "open", "panel": "history"})).unwrap();
    app.run("ui.dock", json!({"operation": "move", "panel": "history", "target": "midi", "zone": "tab"})).unwrap();
    for _ in 0..3 {
        app_frame(&ctx, &mut app, vec![]);
    }
    assert!(app.ui.show_midi_editor, "the MIDI editor is still open");
    assert_ne!(app.ui.docking.layout().panel_state(&soundcraft_ui_egui::docking::Panel::Midi), craft_behavior::dock::PanelState::Front);
    let before = clip_ids(&app);
    assert!(!before.is_empty());
    app.midi.selected = vec![0, 1];
    app_frame(&ctx, &mut app, arrow(Key::Delete));
    assert_eq!(clips(&app), 0, "Delete cleared the Edit selection");
    app.run("edit.undo", json!({})).unwrap();
    assert_eq!(clip_ids(&app), before, "one Undo brings every clip back");
}

/// #1627: a layout change between frames that puts another tab over the MIDI Editor counts at
/// once. The editor's body rect from the frame before is stale, and Delete clears the Edit
/// selection on the very next key, not after the dock redraws.
#[test]
fn delete_right_after_a_tab_covers_the_midi_editor_clears_the_edit_selection() {
    let clips = |app: &SoundApp| app.engine.session().track_by_name("Keys").and_then(|t| t.playlist()).map_or(0, |p| p.clips.len());
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.show_midi_editor = true;
    let end: i64 = 48_000 * 600;
    app.run("edit.select", json!({"tracks": ["Keys"], "start": 0, "end": end})).unwrap();
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    for _ in 0..6 {
        app_frame(&ctx, &mut app, vec![]);
    }
    assert_eq!(app.ui.docking.layout().panel_state(&soundcraft_ui_egui::docking::Panel::Midi), craft_behavior::dock::PanelState::Front);
    app.run("ui.dock", json!({"operation": "open", "panel": "history"})).unwrap();
    app.run("ui.dock", json!({"operation": "move", "panel": "history", "target": "midi", "zone": "tab"})).unwrap();
    assert_ne!(app.ui.docking.layout().panel_state(&soundcraft_ui_egui::docking::Panel::Midi), craft_behavior::dock::PanelState::Front);
    assert!(clips(&app) > 0);
    app.midi.selected = vec![0, 1];
    app_frame(&ctx, &mut app, arrow(Key::Delete));
    assert_eq!(clips(&app), 0, "Delete cleared the Edit selection");
}

#[test]
fn pro_tools_shift_keys_bypass_inserts_and_mute_sends() {
    for os in [OperatingSystem::Mac, OperatingSystem::Windows, OperatingSystem::Nix] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.engine.execute("edit.select", &json!({"tracks": ["Snare"]})).unwrap();
        let ctx = egui::Context::default();
        ctx.set_os(os);
        for (key, id) in [
            (Key::A, "track.bypass_inserts"),
            (Key::Num2, "track.bypass_inserts_ae"),
            (Key::Num3, "track.bypass_inserts_fj"),
            (Key::E, "track.bypass_eq"),
            (Key::C, "track.bypass_dynamics"),
            (Key::V, "track.bypass_reverb"),
            (Key::D, "track.bypass_delay"),
            (Key::W, "track.bypass_modulation"),
            (Key::Q, "track.mute_sends"),
            (Key::Num4, "track.mute_sends_ae"),
            (Key::Num5, "track.mute_sends_fj"),
        ] {
            let before = app.engine.journal.len();
            press(&ctx, &mut app, key, Modifiers::SHIFT);
            assert_eq!(app.engine.journal.len(), before + 1, "{os:?} Shift+{key:?}: {}", app.ui.status);
            assert_eq!(app.engine.journal.back().unwrap().0, id, "{os:?} Shift+{key:?}");
        }
        let muted = |app: &SoundApp| app.engine.session().track_by_name("Snare").unwrap().mixer.sends[0].as_ref().is_some_and(|s| s.mute);
        let was = muted(&app);
        press(&ctx, &mut app, Key::Q, Modifiers::SHIFT);
        assert_ne!(muted(&app), was, "{os:?}");
        press(&ctx, &mut app, Key::Q, Modifiers::SHIFT);
        assert_eq!(muted(&app), was, "{os:?}: a second Shift+Q unmutes");

        // The keys reach the right inserts, not just the right command ids: Kick has an EQ then a compressor.
        app.engine.execute("edit.select", &json!({"tracks": ["Kick"]})).unwrap();
        let bypassed = |app: &SoundApp| -> Vec<bool> {
            app.engine.session().track_by_name("Kick").unwrap().mixer.inserts.iter().take(2).map(|i| i.as_ref().unwrap().bypass).collect()
        };
        let before = bypassed(&app);
        press(&ctx, &mut app, Key::E, Modifiers::SHIFT);
        let after_eq = bypassed(&app);
        assert_ne!(after_eq[0], before[0], "{os:?}: Shift+E flips the EQ");
        assert_eq!(after_eq[1], before[1], "{os:?}: Shift+E leaves the compressor");
        press(&ctx, &mut app, Key::C, Modifiers::SHIFT);
        let after_dyn = bypassed(&app);
        assert_ne!(after_dyn[1], before[1], "{os:?}: Shift+C flips the compressor");
        assert_eq!(after_dyn[0], after_eq[0], "{os:?}: Shift+C leaves the EQ");
    }
}

/// #1991: Cmd+Shift+G (Ctrl+Shift+G off macOS) suspends every group, and a second press brings back the ones
/// that were active.
#[test]
fn cmd_shift_g_suspends_all_groups_and_a_second_press_resumes_them() {
    let pc_ctrl = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
    let mac_cmd = Modifiers { mac_cmd: true, command: true, ..Modifiers::NONE };
    for (os, cmd) in [(OperatingSystem::Mac, mac_cmd), (OperatingSystem::Windows, pc_ctrl), (OperatingSystem::Nix, pc_ctrl)] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let drums = app.run("track.group", json!({"tracks": ["Kick", "Snare"], "name": "Drums"})).unwrap()["group"].clone();
        app.run("track.group", json!({"tracks": ["Bass", "Pad"], "name": "Low"})).unwrap();
        app.run("track.group", json!({"tracks": ["Hats"], "name": "Hats"})).unwrap();
        app.run("track.group_toggle", json!({"group": drums})).unwrap();
        let ctx = egui::Context::default();
        soundcraft_ui_egui::framework::install_headless(&ctx);
        ctx.set_os(os);
        for _ in 0..3 {
            type_in_app(&ctx, &mut app, &[]);
        }
        let active = |app: &SoundApp| app.engine.session().groups.iter().map(|g| g.active).collect::<Vec<_>>();
        assert_eq!(active(&app), [false, true, true], "{os:?}");
        let chord = Modifiers { shift: true, ..cmd };
        let said = app.ui.announcements;
        type_in_app(&ctx, &mut app, &[(Key::G, chord)]);
        assert_eq!(active(&app), [false, false, false], "{os:?}: {}", app.ui.status);
        // Each press is announced to screen readers, wherever the focus is.
        assert_eq!((app.ui.announcement.as_str(), app.ui.announcements), ("Groups suspended", said + 1), "{os:?}");
        assert_eq!(app.ui.status, app.ui.announcement);
        type_in_app(&ctx, &mut app, &[(Key::G, chord)]);
        assert_eq!(active(&app), [false, true, true], "{os:?}: {}", app.ui.status);
        assert_eq!((app.ui.announcement.as_str(), app.ui.announcements), ("Groups resumed", said + 2), "{os:?}");
    }
}

/// Undo and Redo of a group suspension say the state they restore; undoing another edit says nothing of the groups.
#[test]
fn undo_and_redo_of_a_group_suspension_announce_the_restored_state() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("track.group", json!({"tracks": ["Kick", "Snare"], "name": "Drums"})).unwrap();
    app.run("track.group_suspend_all", json!({})).unwrap();
    for (id, says) in [("edit.undo", "Groups resumed"), ("edit.redo", "Groups suspended")] {
        let said = app.ui.announcements;
        app.run(id, json!({})).unwrap();
        assert_eq!((app.ui.status.as_str(), app.ui.announcement.as_str(), app.ui.announcements), (says, says, said + 1), "{id}");
    }
    app.run("track.new", json!({"name": "Extra"})).unwrap();
    let said = app.ui.announcements;
    app.run("edit.undo", json!({})).unwrap();
    assert_eq!(app.ui.announcements, said, "the groups are still suspended: {}", app.ui.status);
}
