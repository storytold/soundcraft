//! Real Edit/Mix panel workflows, persistence, and command ownership without OS windows.
use egui::{Event, Modifiers, PointerButton, Rect, pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp, UiState, docking::Panel};

pub(crate) fn harness(state: Option<UiState>, width: f32, scale: f32) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name":"Voice"})).unwrap();
    if let Some(state) = state {
        app.ui = state;
    }
    let mut h = Harness::builder()
        .with_size(vec2(width, 900.0))
        .with_pixels_per_point(scale)
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(5);
    h
}

/// A panel moved, floated, closed and reopened keeps its recorded floating rectangle through a UI-state reload;
/// the Trim tool and record-arm controls still work, and a floating edit panel does not cover the mix strip used
/// after switching windows.
#[test]
fn move_float_close_reopen_reload_retains_transport_and_mixer_commands() {
    let mut h = harness(None, 1400.0, 1.0);
    h.state_mut().run("ui.dock", json!({"operation":"move","panel":"clips","target":"tracks","zone":"tab"})).unwrap();
    h.run_steps(3);
    assert_eq!(h.state().ui.docking.layout().location(&Panel::Clips).unwrap().anchor, Some(Panel::Tracks));
    h.state_mut().run("ui.dock", json!({"operation":"float","panel":"clips","rect":[400,150,260,320]})).unwrap();
    h.run_steps(5);
    let rect = h.state().ui.docking.layout().floating.iter().find(|g| g.contains(&Panel::Clips)).unwrap().rect;
    h.state_mut().run("ui.dock", json!({"operation":"close","panel":"clips"})).unwrap();
    h.run_steps(4);
    assert!(!h.state().ui.show_clip_list);
    h.state_mut().run("ui.dock", json!({"operation":"open","panel":"clips"})).unwrap();
    h.run_steps(4);
    assert_eq!(h.state().ui.docking.layout().floating.iter().find(|g| g.contains(&Panel::Clips)).unwrap().rect, rect);
    let saved = serde_json::to_string(&h.state().ui).unwrap();
    let expected = serde_json::to_value(&h.state().ui.docking).unwrap();
    let mut reloaded = harness(Some(serde_json::from_str(&saved).unwrap()), 1400.0, 1.0);
    assert_eq!(serde_json::to_value(&reloaded.state().ui.docking).unwrap(), expected);
    reloaded.state_mut().run("ui.dock", json!({"operation":"move","panel":"clips","target":"tracks","zone":"center"})).unwrap();
    reloaded.run_steps(4);
    reloaded.state_mut().run("ui.dock", json!({"operation":"activate","panel":"tracks"})).unwrap();
    reloaded.run_steps(3);
    assert_eq!(reloaded.state().ui.docking.layout().panel_state(&Panel::Tracks), craft_behavior::dock::PanelState::Front);
    reloaded.get_by_label("Trim (F6)").click();
    reloaded.run_steps(3);
    assert_eq!(reloaded.state().engine.session().edit.tool, soundcraft_model::Tool::Trim);
    assert!(!reloaded.state().engine.transport.playing);
    let edit = serde_json::to_value(&reloaded.state().ui.docking).unwrap();
    reloaded.state_mut().ui.window = MainWindow::Mix;
    reloaded.run_steps(5);
    reloaded.state_mut().run("ui.dock", json!({"operation":"float","panel":"tracks","rect":[900,70,220,420]})).unwrap();
    reloaded.run_steps(4);
    assert_eq!(serde_json::to_value(&reloaded.state().ui.docking).unwrap(), edit);
    assert!(!reloaded.state().ui.mix_docking.layout().contains(&Panel::Clips));
    let record = reloaded.get_by_label_contains("Record enable");
    // A real pointer click must remain outside the floating panel's occluding rectangle.
    assert!(!Rect::from_min_size(pos2(900.0, 70.0), vec2(220.0, 420.0)).contains(record.rect().center()));
    record.click();
    reloaded.run_steps(3);
    assert!(reloaded.state().engine.session().tracks[0].mixer.record_arm);
    assert!(!reloaded.state().engine.transport.recording);
}

/// A floating panel is shown where its saved place says, counted from the window's corner, below either window's
/// toolbars, and a drag of it saves the place it was dropped at.
#[test]
fn a_floating_panel_shows_at_its_saved_place_and_a_drag_saves_the_new_one() {
    let near = |a: Rect, b: Rect| a.min.distance(b.min) < 1.0 && a.max.distance(b.max) < 1.0;
    for window in [MainWindow::Edit, MainWindow::Mix] {
        let mut h = harness(None, 1400.0, 1.0);
        h.state_mut().ui.window = window;
        h.run_steps(3);
        let placed = Rect::from_min_size(pos2(500.0, 300.0), vec2(300.0, 320.0));
        h.state_mut().run("ui.dock", json!({"operation":"float","panel":"history","rect":[500,300,300,320]})).unwrap();
        h.run_steps(5);
        let saved = |h: &Harness<'_, SoundApp>| {
            let ui = &h.state().ui;
            let workspace = if window == MainWindow::Edit { &ui.docking } else { &ui.mix_docking };
            workspace.layout().floating.iter().find(|g| g.contains(&Panel::History)).unwrap().rect
        };
        let shown = |h: &Harness<'_, SoundApp>, at: Rect| h.ctx.memory(|m| m.layer_ids().filter_map(|l| m.area_rect(l.id)).any(|r| near(r, at)));
        assert_eq!(saved(&h), placed);
        assert!(shown(&h, placed), "the panel is on screen at its saved place");

        // Drag it by the empty part of its header.
        let (from, by) = (pos2(placed.center().x + 40.0, placed.min.y + 10.0), vec2(60.0, 40.0));
        h.event(Event::PointerMoved(from));
        h.run_steps(1);
        h.event(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        h.run_steps(1);
        for k in 1..=6 {
            h.event(Event::PointerMoved(from + by * (k as f32 / 6.0)));
            h.run_steps(1);
        }
        h.event(Event::PointerButton { pos: from + by, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        h.run_steps(5);
        assert!(near(saved(&h), placed.translate(by)), "the drag saved {:?}", saved(&h));
        assert!(shown(&h, placed.translate(by)), "and the panel stays where it was dropped");
    }
}

/// A floating panel at the far end of the places a layout may hold doesn't blank the window.
#[test]
fn a_floating_panel_far_outside_the_window_keeps_the_other_panels_on_screen() {
    let mut h = harness(None, 1400.0, 1.0);
    h.state_mut().run("ui.dock", json!({"operation":"float","panel":"history","rect":[-1000000,-1000000,300,320]})).unwrap();
    h.run_steps(5);
    assert!(h.query_by_label_contains("Record enable").is_some(), "the track is still shown");
}

/// The Step Sequencer is the MIDI Editor's view, and that editor is in the Edit layout only.
#[test]
fn the_step_sequencer_opens_the_edit_layout_from_mix_but_not_over_a_separate_mix_window() {
    let mut h = harness(None, 1400.0, 1.0);
    h.state_mut().ui.window = MainWindow::Mix;
    h.run_steps(4);
    h.state_mut().run("window.step_grid", json!({"value": true})).unwrap();
    h.run_steps(4);
    assert_eq!(h.state().ui.window, MainWindow::Edit, "the editor is on screen");
    assert!(h.state().ui.docking.layout().contains(&Panel::Midi));

    h.state_mut().run("window.step_grid", json!({"value": false})).unwrap();
    h.state_mut().run("window.mix", json!({})).unwrap();
    h.state_mut().run("window.mix_separate", json!({"value": true})).unwrap();
    h.run_steps(4);
    h.state_mut().run("window.step_grid", json!({"value": true})).unwrap();
    h.run_steps(4);
    assert_eq!(h.state().ui.window, MainWindow::Mix, "the Mix window stays where it is");
}

/// Bring to Front from the Mix window shows the MIDI Editor, which lives in the Edit layout.
#[test]
fn bring_to_front_from_mix_opens_the_edit_layout() {
    let mut h = harness(None, 1400.0, 1.0);
    h.state_mut().ui.window = MainWindow::Mix;
    h.run_steps(4);
    h.state_mut().run("window.midi_front", json!({})).unwrap();
    h.run_steps(4);
    assert_eq!(h.state().ui.window, MainWindow::Edit, "the editor is on screen");
    assert!(h.state().ui.docking.layout().contains(&Panel::Midi));
}

/// A MIDI Editor that is a tab behind another panel comes to the front when the Step Sequencer or Bring to Front asks for it.
#[test]
fn the_step_sequencer_and_bring_to_front_show_a_midi_editor_that_is_a_tab_behind_another_panel() {
    for command in ["window.step_grid", "window.midi_front"] {
        let mut h = harness(None, 1400.0, 1.0);
        h.state_mut().run("window.midi_editor", json!({"value": true})).unwrap();
        h.run_steps(4);
        h.state_mut().run("ui.dock", json!({"operation":"move","panel":"midi","target":"tracks","zone":"tab"})).unwrap();
        h.run_steps(3);
        h.state_mut().run("ui.dock", json!({"operation":"activate","panel":"tracks"})).unwrap();
        h.run_steps(3);
        let state = |h: &Harness<'_, SoundApp>| h.state().ui.docking.layout().panel_state(&Panel::Midi);
        assert_ne!(state(&h), craft_behavior::dock::PanelState::Front, "set up behind Tracks");
        h.state_mut().run(command, json!({})).unwrap();
        h.run_steps(4);
        assert_eq!(state(&h), craft_behavior::dock::PanelState::Front, "{command}");
    }
}

#[test]
fn activating_a_hidden_panel_shows_it_and_its_window_flag() {
    let mut h = harness(None, 1400.0, 1.0);
    h.state_mut().run("ui.dock", json!({"operation":"close","panel":"tracks"})).unwrap();
    h.run_steps(4);
    assert!(!h.state().ui.show_tracks_list);
    h.state_mut().run("ui.dock", json!({"operation":"activate","panel":"tracks"})).unwrap();
    h.run_steps(4);
    assert!(h.state().ui.show_tracks_list);
    assert_eq!(h.state().ui.docking.layout().panel_state(&Panel::Tracks), craft_behavior::dock::PanelState::Front);
}

#[test]
fn invalid_docking_requests_are_atomic_in_edit_and_mix() {
    let mut h = harness(None, 1400.0, 1.0);
    for window in [MainWindow::Edit, MainWindow::Mix] {
        h.state_mut().ui.window = window;
        h.run_steps(4);
        let before = serde_json::to_value(&h.state().ui).unwrap();
        for params in [
            json!({"operation":"close","panel":"canvas"}),
            json!({"operation":"move","panel":"tracks","target":"canvas","zone":"center"}),
            json!({"operation":"float","panel":"tracks","rect":[0,0,-1,100]}),
        ] {
            assert!(h.state_mut().run("ui.dock", params).is_err());
            assert_eq!(serde_json::to_value(&h.state().ui).unwrap(), before);
        }
        if window == MainWindow::Mix {
            assert!(h.state_mut().run("ui.dock", json!({"operation":"open","panel":"midi"})).is_err());
        }
        assert_eq!(h.state().engine.session().tracks.len(), 1);
    }
}

#[test]
fn docking_renders_edit_and_mix_default_floating_and_redocked() {
    for width in [1000.0, 1400.0] {
        for scale in [1.0, 2.0] {
            for window in [MainWindow::Edit, MainWindow::Mix] {
                let mut h = harness(Some(UiState { window, ..Default::default() }), width, scale);
                h.state_mut().engine = soundcraft_engine::demo::demo_engine();
                for state in ["default", "floating", "redocked"] {
                    if state == "floating" {
                        h.state_mut().run("ui.dock", json!({"operation":"float","panel":"tracks","rect":[100,80,260,500]})).unwrap();
                    } else if state == "redocked" {
                        h.state_mut().run("ui.dock", json!({"operation":"move","panel":"tracks","target":"canvas","zone":"left"})).unwrap();
                    }
                    h.run_steps(5);
                    soundcraft_ui_egui::docking::validate(&h.state().ui.docking).unwrap();
                    soundcraft_ui_egui::docking::validate(&h.state().ui.mix_docking).unwrap();
                    if let Ok(directory) = std::env::var("CRAFT_UI_DOCKING_DIR") {
                        std::fs::create_dir_all(&directory).unwrap();
                        h.render().unwrap().save(format!("{directory}/sound-{window:?}-{width}-{scale}-{state}.png")).unwrap();
                    }
                }
            }
        }
    }
}

#[test]
fn reset_is_enabled_and_resolves_in_native_and_in_window_menu_trees() {
    use soundcraft_ui_egui::menus;
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let path = "Window > Reset Panel Layout";
    let extra: Vec<_> = menus::UI_COMMANDS.iter().map(|(id, _, path, _)| (*path, *id)).collect();
    assert_eq!(menus::command_for_path(path, &extra).as_deref(), Some("ui.dock.reset"));
    let tree = menus::tree();
    let window = tree.iter().find(|node| node.label == "Window").unwrap();
    assert!(window.children.iter().any(|node| node.path == path));
    assert!(menus::item_state(&app, path, Some("ui.dock.reset")).0);
    app.run("ui.dock", json!({"operation":"float","panel":"tracks","rect":[50,60,260,420]})).unwrap();
    menus::invoke_menu(&mut app, "ui.dock.reset", path);
    assert!(!app.ui.docking.layout().floating.iter().any(|group| group.contains(&Panel::Tracks)));
}

#[test]
fn legacy_preferences_restore_the_theme_and_validate_default_docking() {
    let mut value = serde_json::to_value(UiState { theme: soundcraft_ui_egui::theme::ThemeMode::Light, ..Default::default() }).unwrap();
    let object = value.as_object_mut().unwrap();
    object.remove("docking");
    object.remove("mix_docking");
    let restored: UiState = serde_json::from_value(value).unwrap();
    assert_eq!(restored.theme, soundcraft_ui_egui::theme::ThemeMode::Light);
    soundcraft_ui_egui::docking::validate(&restored.docking).unwrap();
    soundcraft_ui_egui::docking::validate_mix(&restored.mix_docking).unwrap();
}

/// A floating window saved as one `{panels, active, rect}` group, as releases before the shared docking model wrote
/// it, loads as one window and keeps its panels, active tab and place when written back and read again.
#[test]
fn a_floating_window_saved_in_the_one_group_shape_round_trips() {
    let mut settings = serde_json::to_value(UiState { show_midi_editor: true, ..Default::default() }).unwrap();
    settings["docking"]["layout"]["floating"] = json!([{"panels": ["memory", "history"], "active": 1, "rect": [300.0, 120.0, 420.0, 360.0]}]);
    let state: UiState = serde_json::from_value(settings).unwrap();
    soundcraft_ui_egui::docking::validate(&state.docking).unwrap();
    let floating = &state.docking.layout().floating;
    assert_eq!(floating.len(), 1);
    let groups = floating[0].groups();
    assert_eq!(groups.len(), 1);
    assert_eq!((groups[0].panels.clone(), groups[0].active), (vec![Panel::Memory, Panel::History], 1));
    let root = state.docking.layout().root.clone().unwrap();

    let mut state = state;
    state.show_memory_locations = true;
    state.show_undo_history = true;
    let h = harness(Some(state), 1400.0, 1.0);
    assert_eq!(h.state().ui.docking.layout().root.as_ref(), Some(&root), "drawing the loaded layout must not rearrange it");
    let reread: UiState = serde_json::from_value(serde_json::to_value(&h.state().ui).unwrap()).unwrap();
    let window = reread.docking.layout().floating.iter().find(|window| window.contains(&Panel::Memory)).unwrap();
    assert!(window.contains(&Panel::History));
    assert_eq!(window.groups()[0].active, 1);
    assert_eq!(window.rect, Rect::from_min_size(pos2(300.0, 120.0), vec2(420.0, 360.0)));
}

#[test]
fn malformed_dock_operations_name_the_field() {
    let mut h = harness(None, 1400.0, 1.0);
    for (params, error) in [
        (json!({"operation":"close"}), "panel is required"),
        (json!({"operation":"close","panel":"mixer"}), "Unknown panel: mixer"),
        (
            json!({"operation":"move","panel":"clips","target":"tracks","zone":"middle"}),
            "zone must be tab, center, left, right, top, bottom, above or below",
        ),
    ] {
        assert_eq!(h.state_mut().run("ui.dock", params).unwrap_err(), error);
    }
}

/// Panels hidden one by one reopen into their original floating window, rebuilding the hidden-anchor chain in the
/// process.
#[test]
fn panels_hidden_one_by_one_reopen_into_their_recorded_window() {
    use craft_behavior::dock::{Action, Floating, Permissions};
    let allow = |_: &Panel| Permissions::default();
    let mut state = UiState::default();
    let mut layout = state.docking.layout().clone();
    layout.floating.retain(|window| !window.contains(&Panel::History));
    let window = layout.floating.iter_mut().find(|window| window.contains(&Panel::Memory)).unwrap();
    let rect = window.rect;
    *window = Floating::single(window.id, vec![Panel::Memory, Panel::History], 0, rect);
    state.docking = soundcraft_ui_egui::docking::Workspace::new(layout);
    state.docking.apply(Action::close(Panel::Memory), false, allow).unwrap();
    state.docking.apply(Action::close(Panel::History), false, allow).unwrap();
    let mut hidden = state.docking.hidden().to_vec();
    let own = &mut hidden.iter_mut().find(|(panel, _)| *panel == Panel::Memory).unwrap().1;
    assert_eq!(own.anchor, Some(Panel::History));
    // Only the outer hidden anchor retains a floating fallback, so the chain walk is required.
    own.floating = None;
    let own = own.clone();
    state.docking = soundcraft_ui_egui::docking::Workspace::from_parts(state.docking.layout().clone(), hidden, state.docking.floated().to_vec());
    assert_eq!(state.docking.layout().clone().restore(Panel::Memory, &own), Err(craft_behavior::dock::DockError::MissingTarget));
    state.show_memory_locations = false;
    state.show_undo_history = false;
    let mut h = harness(Some(state), 1400.0, 1.0);
    h.state_mut().run("ui.dock", json!({"operation":"open","panel":"memory"})).unwrap();
    h.run_steps(4);
    let hidden_history = &h.state().ui.docking.hidden().iter().find(|(panel, _)| *panel == Panel::History).unwrap().1;
    assert_eq!(hidden_history.anchor, Some(Panel::Memory), "the restored chain reverses its hidden neighbour's anchor");
    h.state_mut().run("ui.dock", json!({"operation":"open","panel":"history"})).unwrap();
    h.run_steps(4);
    let layout = h.state().ui.docking.layout();
    let window = layout.floating.iter().find(|window| window.contains(&Panel::Memory)).expect("Memory reopens in its window");
    assert!(window.contains(&Panel::History), "the hidden chain reopens History in Memory's window: {window:?}");
    assert_eq!(window.rect, rect);
    assert!(h.state().ui.show_memory_locations && h.state().ui.show_undo_history);
    soundcraft_ui_egui::docking::validate(&h.state().ui.docking).unwrap();
}
