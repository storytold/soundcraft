use egui::accesskit::Role;
use egui::{Event, Modifiers, PointerButton, Pos2, Rect, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_model::{AutoParam, Insert, Route, Track, TrackId};
use soundcraft_ui_egui::edit_window::HEADER_W;
use soundcraft_ui_egui::{Gesture, MainWindow, Services, SoundApp};

const CMD: Modifiers = Modifiers { mac_cmd: true, command: true, ..Modifiers::NONE };
const ALT: Modifiers = Modifiers { alt: true, ..Modifiers::NONE };

/// Feed one harness frame through the raw-input hook before stepping, so scripted input reaches the app.
fn step(h: &mut Harness<'_, SoundApp>) {
    let mut raw = std::mem::take(h.input_mut());
    let ctx = h.ctx.clone();
    h.state_mut().raw_input_hook(&ctx, &mut raw);
    *h.input_mut() = raw;
    h.step();
}

fn press(h: &mut Harness<'_, SoundApp>, pos: Pos2, button: PointerButton, modifiers: Modifiers) {
    h.state_mut().synthetic.extend([
        Event::ModifiersChanged(modifiers),
        Event::PointerMoved(pos),
        Event::PointerButton { pos, button, pressed: true, modifiers },
        Event::PointerButton { pos, button, pressed: false, modifiers },
        Event::ModifiersChanged(Modifiers::NONE),
    ]);
    for _ in 0..10 {
        step(h);
    }
}

fn click(h: &mut Harness<'_, SoundApp>, pos: Pos2) {
    press(h, pos, PointerButton::Primary, Modifiers::NONE);
}

fn kick(h: &Harness<'_, SoundApp>) -> Track {
    h.state().engine.session().track_by_name("Kick").cloned().unwrap()
}

fn insert(h: &Harness<'_, SoundApp>, slot: usize) -> Option<String> {
    kick(h).mixer.inserts.get(slot).cloned().flatten().map(|i| i.plugin)
}

fn bypassed(h: &Harness<'_, SoundApp>, slot: usize) -> bool {
    kick(h).mixer.inserts.get(slot).cloned().flatten().is_some_and(|i| i.bypass)
}

fn harness(track: &str, height: &str, view: &str) -> (Harness<'static, SoundApp>, TrackId, [f32; 4]) {
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    header_harness(app, track, height, view)
}

fn header_harness(mut app: SoundApp, track: &str, height: &str, view: &str) -> (Harness<'static, SoundApp>, TrackId, [f32; 4]) {
    app.run(view, json!({})).unwrap();
    app.run("track.height", json!({"tracks": [track], "height": height})).unwrap();
    let id = app.engine.session().track_by_name(track).unwrap().id;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    for _ in 0..6 {
        step(&mut h);
    }
    let row = h.state().edit_layout.rows.iter().find(|(t, _)| *t == id.0).map(|(_, r)| *r).unwrap();
    (h, id, row)
}

#[test]
fn header_keys_freeze_silence_and_show_automation() {
    let (mut h, kick_id, row) = harness("Kick", "medium", "view.edit_io");
    let at = |x: f32, y: f32| pos2(row[0] + x, row[1] + y);

    click(&mut h, at(23.5, 65.5));
    for _ in 0..100_000 {
        if kick(&h).frozen {
            break;
        }
        step(&mut h);
    }
    assert!(kick(&h).frozen);

    click(&mut h, at(46.5, 65.5));
    let off = h.get_by_label("off").rect().center();
    click(&mut h, off);
    assert!(kick(&h).inactive);

    click(&mut h, at(7.5, row[3] - row[1] - 7.5));
    assert_eq!(kick(&h).view, "volume");

    // The fader button beside the Output selector opens Kick's Output window (#1392).
    click(&mut h, at(HEADER_W + 81.5, 29.5));
    assert_eq!(h.state().ui.output_window, Some(kick_id));
    assert_eq!(h.state().ui.window, MainWindow::Edit);
}

#[test]
fn inactive_tracks_disable_mixer_buttons_and_slots_until_reactivated() {
    let (mut h, id, _) = harness("Kick", "medium", "view.edit_inserts_ae");
    let mut run = |command, params| h.state_mut().run(command, params).unwrap();
    run("view.edit_sends_ae", json!({}));
    run("mix.send", json!({"track": id.0, "slot": 0, "bus": "Verb", "level_db": -12.0, "pre_fader": true}));
    run("mix.mute", json!({"track": id.0, "value": true}));
    let before = serde_json::to_value(kick(&h).mixer).unwrap();
    let labels = [
        "Mute for Kick",
        "Solo for Kick",
        "Record enable for Kick",
        "Input monitoring for Kick",
        "Insert A for Kick",
        "Insert C for Kick",
        "a, Send A for Kick",
        "Verb, Send A level for Kick",
        "b, Send B for Kick",
    ];

    for window in [MainWindow::Edit, MainWindow::Mix] {
        h.state_mut().ui.window = window;
        h.state_mut().ui.plugin_windows.push((id, 0));
        h.state_mut().ui.send_window = Some((id, 0));
        h.state_mut().run("track.make_inactive", json!({"tracks": [id.0], "inactive": true})).unwrap();
        h.run_steps(4);
        assert!(kick(&h).inactive);
        assert!(h.state().ui.plugin_windows.is_empty());
        assert!(h.state().ui.send_window.is_none());
        for label in labels {
            let node = h.get_by_label(label);
            assert!(node.accesskit_node().is_disabled(), "{window:?}: {label}");
            let at = node.rect().center();
            click(&mut h, at);
        }
        assert!(h.query_by_label("DESTINATION").is_none());
        assert!(h.state().ui.plugin_windows.is_empty());
        assert!(h.state().ui.send_window.is_none());
        assert_eq!(serde_json::to_value(kick(&h).mixer).unwrap(), before);
        assert!(!h.get_by_label("Mute for Snare").accesskit_node().is_disabled());

        h.state_mut().run("track.make_inactive", json!({"tracks": [id.0], "inactive": false})).unwrap();
        h.run_steps(4);
        for label in labels {
            assert!(!h.get_by_label(label).accesskit_node().is_disabled(), "{window:?}: {label}");
        }
        assert!(!kick(&h).inactive);
        assert_eq!(serde_json::to_value(kick(&h).mixer).unwrap(), before);
    }
    let mute = h.get_by_label("Mute for Kick").rect().center();
    click(&mut h, mute);
    assert!(!kick(&h).mixer.mute);
}

/// The colours painted inside the control named `label`: its faces, marks and text.
fn painted(h: &Harness<'_, SoundApp>, label: &str) -> Vec<egui::Color32> {
    let area = h.get_by_label(label).rect().expand(2.0);
    let mut colors = Vec::new();
    for clipped in &h.output().shapes {
        if !area.contains_rect(clipped.shape.visual_bounding_rect()) {
            continue;
        }
        match &clipped.shape {
            egui::Shape::Mesh(mesh) => colors.extend(mesh.vertices.iter().map(|v| v.color)),
            egui::Shape::Text(text) => colors.extend(text.galley.job.sections.iter().map(|s| s.format.color)),
            egui::Shape::Circle(circle) => colors.push(circle.fill),
            _ => {}
        }
    }
    assert!(!colors.is_empty(), "{label} painted nothing");
    colors
}

#[test]
fn inactive_tracks_still_show_bypassed_inserts_and_muted_sends() {
    let (mut h, id, _) = harness("Kick", "medium", "view.edit_inserts_ae");
    let mut run = |command, params| h.state_mut().run(command, params).unwrap();
    run("view.edit_sends_ae", json!({}));
    run("mix.send", json!({"track": id.0, "slot": 0, "bus": "Verb"}));
    run("track.make_inactive", json!({"tracks": [id.0], "inactive": true}));

    for window in [MainWindow::Edit, MainWindow::Mix] {
        h.state_mut().ui.window = window;
        h.run_steps(4);
        let (insert, send) = (painted(&h, "Insert A for Kick"), painted(&h, "a, Send A for Kick"));
        h.state_mut().run("mix.insert_bypass", json!({"track": id.0, "slot": 0, "value": true})).unwrap();
        h.state_mut().run("mix.send_level", json!({"track": id.0, "slot": 0, "mute": true})).unwrap();
        h.run_steps(4);
        assert_ne!(painted(&h, "Insert A for Kick"), insert, "{window:?}: the bypassed insert looks active");
        assert_ne!(painted(&h, "a, Send A for Kick"), send, "{window:?}: the muted send looks unmuted");
        h.state_mut().run("mix.insert_bypass", json!({"track": id.0, "slot": 0, "value": false})).unwrap();
        h.state_mut().run("mix.send_level", json!({"track": id.0, "slot": 0, "mute": false})).unwrap();
        h.run_steps(4);
        assert_eq!(painted(&h, "Insert A for Kick"), insert, "{window:?}");
        assert_eq!(painted(&h, "a, Send A for Kick"), send, "{window:?}");
    }
}

#[test]
fn inactive_edit_instrument_field_closes_and_cannot_reopen_the_picker() {
    let (mut h, id, _) = harness("Keys", "large", "view.edit_io");
    let field = "Instrument for Keys";
    let before = track(&h, "Keys").instrument.unwrap().plugin;
    let active = h.get_by_label(field);
    assert!(!active.accesskit_node().is_disabled());
    let at = active.rect().center();
    click(&mut h, at);
    assert!(h.query_by_label("Built-in").is_some());

    h.state_mut().run("track.make_inactive", json!({"tracks": [id.0], "inactive": true})).unwrap();
    h.run_steps(4);
    assert!(!egui::Popup::is_any_open(&h.ctx));
    assert!(h.get_by_label(field).accesskit_node().is_disabled());
    click(&mut h, at);
    assert!(h.query_by_label("Built-in").is_none());
    assert_eq!(track(&h, "Keys").instrument.unwrap().plugin, before);

    h.state_mut().run("track.make_inactive", json!({"tracks": [id.0], "inactive": false})).unwrap();
    h.run_steps(4);
    assert!(!h.get_by_label(field).accesskit_node().is_disabled());
    click(&mut h, at);
    assert!(h.query_by_label("Built-in").is_some());
}

#[test]
fn track_menu_offers_instrument_actions_only_for_active_tracks() {
    let (mut h, id, _) = harness("Keys", "large", "view.edit_io");
    h.state_mut().engine.session_mut().edit.selected_tracks = vec![id];
    let before = track(&h, "Keys").instrument.unwrap().plugin;
    // Track > Instrument, in the in-window menu bar.
    let open_picker = |h: &mut Harness<'_, SoundApp>| {
        let track_menu = h.get_by_label("Track").rect().center();
        click(h, track_menu);
        let instrument_menu = h.get_by_label("Instrument").rect().center();
        click(h, instrument_menu);
    };

    h.state_mut().run("track.make_inactive", json!({"tracks": [id.0], "inactive": true})).unwrap();
    h.run_steps(4);
    open_picker(&mut h);
    assert!(h.get_by_label("Instrument").accesskit_node().is_disabled(), "the Track menu stays open with Instrument disabled");
    assert!(h.query_by_label("Search instruments…").is_none());
    assert!(h.query_by_label("Edit Parameters…").is_none());
    assert!(h.state().ui.plugin_windows.is_empty());
    assert_eq!(track(&h, "Keys").instrument.unwrap().plugin, before);
    click(&mut h, pos2(800.0, 990.0));

    h.state_mut().run("track.make_inactive", json!({"tracks": [id.0], "inactive": false})).unwrap();
    h.run_steps(4);
    open_picker(&mut h);
    let plugin = soundcraft_dsp::plugins().iter().find(|p| p.is_instrument && p.id != before).unwrap();
    let pick = h.get_by_label_contains(plugin.name).rect().center();
    // A picked row reaches the app in the host's `before_input` of the next frame, as the menu bar's tests drive it.
    let host_step = |h: &mut Harness<'_, SoundApp>, event: Option<Event>| {
        h.input_mut().events.extend(event);
        let mut raw = std::mem::take(h.input_mut());
        let ctx = h.ctx.clone();
        h.state_mut().raw_input_hook(&ctx, &mut raw);
        h.state_mut().before_input(&ctx, &raw);
        *h.input_mut() = raw;
        h.step();
    };
    let button = |pressed| Event::PointerButton { pos: pick, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    for event in [Event::PointerMoved(pick), button(true), button(false)] {
        host_step(&mut h, Some(event));
    }
    for _ in 0..4 {
        host_step(&mut h, None);
    }
    assert_eq!(track(&h, "Keys").instrument.unwrap().plugin, plugin.id);
}

/// A stereo track pans each channel, and each panner has an automation lane of its own to pick (#2850).
#[test]
fn the_track_view_menu_offers_a_lane_for_each_panner() {
    // The mix doesn't pan a master fader or a VCA.
    for (kind, format, stereo) in [("audio", "mono", false), ("audio", "stereo", true), ("master", "stereo", false), ("vca", "stereo", false)] {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"name": "Pad", "kind": kind, "format": format})).unwrap();
        let (mut h, _, _) = header_harness(app, "Pad", "medium", "view.edit_io");
        let selector = h.get_by_label("Track view for Pad").rect().center();
        click(&mut h, selector);
        assert!(h.query_by_label("pan").is_some(), "{format} {kind}: the menu didn't open");
        let right = h.query_by_label("pan 2").map(|entry| entry.rect().center());
        assert_eq!(right.is_some(), stereo, "{format} {kind}: a lane for the right panner is offered only where there is one");
        if let Some(right) = right {
            click(&mut h, right);
            assert_eq!(AutoParam::parse(&track(&h, "Pad").view), Some(AutoParam::Pan(1)), "the picked view is the right panner's");
        }
    }
}

/// From the Edit window's insert column, clicking a plugin opens it, Cmd-click bypasses it, right-click changes or
/// removes it through the menu and an empty slot adds a plugin.
#[test]
fn edit_window_insert_slots_open_change_and_add_plugins() {
    let (mut h, kick, row) = harness("Kick", "medium", "view.edit_inserts_ae");
    let slot = |i: usize| pos2(row[0] + HEADER_W + 37.5, row[1] + 8.5 + i as f32 * 18.0);

    click(&mut h, slot(0));
    assert!(h.state().ui.plugin_windows.contains(&(kick, 0)));
    h.state_mut().ui.plugin_windows.clear();

    press(&mut h, slot(0), PointerButton::Primary, CMD);
    assert!(bypassed(&h, 0));
    assert!(h.state().ui.plugin_windows.is_empty());

    press(&mut h, slot(1), PointerButton::Secondary, Modifiers::NONE);
    let remove = h.get_by_label("no insert").rect().center();
    click(&mut h, remove);
    assert_eq!(insert(&h, 1), None);

    // A click on an empty slot opens the slot panel for it; the quick menu is on right-click.
    click(&mut h, slot(2));
    assert!(h.state().ui.show_plugin_slot);
    assert_eq!(h.state().plugin_slot.slot, Some((kick, 2)));
    h.state_mut().ui.show_plugin_slot = false;
    step(&mut h);

    let plugin = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap();
    press(&mut h, slot(2), PointerButton::Secondary, Modifiers::NONE);
    let category = h.get_by_label(&format!("{:?}", plugin.category)).rect().center();
    h.state_mut().synthetic.push(Event::PointerMoved(category));
    for _ in 0..10 {
        step(&mut h);
    }
    let pick = h.get_by_label(plugin.name).rect().center();
    click(&mut h, pick);
    assert_eq!(insert(&h, 2).as_deref(), Some(plugin.id));
}

/// On an instrument track an insert slot's menu also lists instruments; picking one assigns the
/// track's instrument through `mix.instrument`, leaving the insert slot empty (#372).
#[test]
fn instrument_tracks_list_instruments_in_the_insert_menu() {
    let (mut h, _, _) = harness("Kick", "medium", "view.edit_inserts_ae");
    h.state_mut().run("track.new", json!({"kind": "instrument", "name": "VI"})).unwrap();
    h.state_mut().run("track.height", json!({"tracks": ["VI"], "height": "medium"})).unwrap();
    for _ in 0..6 {
        step(&mut h);
    }
    let id = h.state().engine.session().track_by_name("VI").unwrap().id;
    h.state_mut().run("view.scroll_into_view", json!({"track": "VI"})).unwrap();
    for _ in 0..4 {
        step(&mut h);
    }

    let slot = h.get_by_label("Insert A for VI").rect();
    assert!(h.ctx.content_rect().contains(slot.center()), "the named insert slot is visible after scrolling");
    press(&mut h, slot.center(), PointerButton::Secondary, Modifiers::NONE);
    assert!(h.query_by_label("Instruments").is_some(), "right-clicking the named insert slot opened its menu");
    let instruments = h.get_by_label("Instruments").rect().center();
    h.state_mut().synthetic.push(Event::PointerMoved(instruments));
    for _ in 0..10 {
        step(&mut h);
    }
    let pick = h.get_by_label("Drum Synth").rect().center();
    click(&mut h, pick);

    let t = h.state().engine.session().track(id).unwrap();
    assert_eq!(t.instrument.as_ref().map(|i| i.plugin.as_str()), Some("drum_synth"));
    assert!(t.mixer.inserts.first().is_none_or(Option::is_none));
}

/// An instrument picked in an Edit window insert shows in the Instruments column, which comes on when it is hidden and
/// stays on when it is shown. Loading it is still one undo step.
#[test]
fn an_instrument_picked_in_the_edit_window_shows_there() {
    for (kind, shown_before) in [("midi", false), ("midi", true), ("instrument", false)] {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"name": "Seq", "kind": kind})).unwrap();
        if shown_before {
            app.run("view.edit_instruments", json!({})).unwrap();
        }
        let (mut h, id, _) = header_harness(app, "Seq", "medium", "view.edit_inserts_ae");
        let column = |h: &Harness<'_, SoundApp>| h.state().engine.session().edit.flag("edit_view.instruments");
        assert_eq!(column(&h), shown_before);
        let steps = undo_steps(&h);
        let held = |h: &Harness<'_, SoundApp>| h.state().engine.session().track(id).unwrap().instrument.as_ref().map(|i| i.plugin.clone());
        let before = held(&h);

        let slot = h.get_by_label("Insert A for Seq").rect().center();
        press(&mut h, slot, PointerButton::Secondary, Modifiers::NONE);
        let instruments = h.get_by_label("Instruments").rect().center();
        h.state_mut().synthetic.push(Event::PointerMoved(instruments));
        for _ in 0..10 {
            step(&mut h);
        }
        let pick = h.get_by_label("Drum Synth").rect().center();
        click(&mut h, pick);
        for _ in 0..4 {
            step(&mut h);
        }

        assert_eq!(held(&h).as_deref(), Some("drum_synth"), "{kind}");
        assert!(column(&h), "{kind}, column shown before: {shown_before}");
        let short = soundcraft_dsp::plugin_info("drum_synth").unwrap().short_name;
        let shown: Vec<_> = h.query_all_by_label_contains("Instrument for Seq").filter_map(|n| n.accesskit_node().label()).collect();
        assert!(shown.iter().any(|l| l.starts_with(short)), "{kind}: {shown:?}");
        assert_eq!(undo_steps(&h), steps + 1, "{kind}");
        assert!(h.state_mut().engine.undo());
        assert_eq!(held(&h), before, "{kind}");
        assert!(column(&h), "{kind}: the column is a view setting, which undo leaves");
    }
}

/// Picked in Mix, it leaves the Edit window's columns alone, also when Mix floats inside the main window.
#[test]
fn an_instrument_picked_in_a_floating_mix_leaves_the_edit_columns_alone() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Seq", "kind": "midi"})).unwrap();
    app.run("window.mix_separate", json!({"value": true})).unwrap();
    // The Edit window shows no inserts here, so the slot is the one in Mix.
    let (mut h, id, _) = header_harness(app, "Seq", "medium", "view.edit_comments");
    assert!(h.ctx.embed_viewports(), "Mix floats inside the main window");

    let slot = h.get_by_label("Insert A for Seq").rect().center();
    press(&mut h, slot, PointerButton::Secondary, Modifiers::NONE);
    let instruments = h.get_by_label("Instruments").rect().center();
    h.state_mut().synthetic.push(Event::PointerMoved(instruments));
    for _ in 0..10 {
        step(&mut h);
    }
    let pick = h.get_by_label("Drum Synth").rect().center();
    click(&mut h, pick);
    for _ in 0..4 {
        step(&mut h);
    }

    let session = h.state().engine.session();
    assert_eq!(session.track(id).unwrap().instrument.as_ref().map(|i| i.plugin.as_str()), Some("drum_synth"));
    assert!(!session.edit.flag("edit_view.instruments"));
}

/// Picking an instrument from a filled insert slot's menu still assigns the track's instrument:
/// the existing effect in that insert slot is not replaced or lost (#372).
#[test]
fn picking_an_instrument_from_a_filled_insert_slot_keeps_the_insert() {
    let (mut h, _, _) = harness("Kick", "medium", "view.edit_inserts_ae");
    h.state_mut().run("track.new", json!({"kind": "instrument", "name": "VI"})).unwrap();
    let id = h.state().engine.session().track_by_name("VI").unwrap().id;
    let effect = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap();
    h.state_mut().run("mix.insert", json!({"track": id.0, "slot": 0, "plugin": effect.id})).unwrap();
    h.state_mut().run("track.height", json!({"tracks": ["VI"], "height": "medium"})).unwrap();
    h.state_mut().run("view.scroll_into_view", json!({"track": "VI"})).unwrap();
    for _ in 0..6 {
        step(&mut h);
    }

    let slot = h.get_by_label("Insert A for VI").rect();
    assert!(h.ctx.content_rect().contains(slot.center()), "the named insert slot is visible after scrolling");
    press(&mut h, slot.center(), PointerButton::Secondary, Modifiers::NONE);
    assert!(h.query_by_label("Instruments").is_some(), "right-clicking the filled insert slot opened its menu");
    let instruments = h.get_by_label("Instruments").rect().center();
    h.state_mut().synthetic.push(Event::PointerMoved(instruments));
    for _ in 0..10 {
        step(&mut h);
    }
    let pick = h.get_by_label("Drum Synth").rect().center();
    click(&mut h, pick);

    let t = h.state().engine.session().track(id).unwrap();
    assert_eq!(t.instrument.as_ref().map(|i| i.plugin.as_str()), Some("drum_synth"));
    assert_eq!(t.mixer.inserts.first().and_then(|i| i.as_ref()).map(|i| i.plugin.as_str()), Some(effect.id));
}

/// An audio track's insert menu has no Instruments section.
#[test]
fn audio_tracks_do_not_list_instruments_in_the_insert_menu() {
    let (mut h, _, row) = harness("Kick", "medium", "view.edit_inserts_ae");
    let slot = |i: usize| pos2(row[0] + HEADER_W + 37.5, row[1] + 8.5 + i as f32 * 18.0);
    press(&mut h, slot(4), PointerButton::Secondary, Modifiers::NONE);
    let popup = popup_rect(&h);
    assert!(
        h.query_all_by_role(egui::accesskit::Role::TextInput).any(|node| popup.contains_rect(node.rect())),
        "right-clicking the insert slot opened its menu search"
    );
    assert!(h.query_by_label("Instruments").is_none());
}

/// The insert menu's Instruments section follows the user's hidden marks too (#372).
#[test]
fn a_hidden_instrument_stays_out_of_the_insert_menus_instruments() {
    let (mut h, _, _) = harness("Kick", "medium", "view.edit_inserts_ae");
    h.state_mut().run("track.new", json!({"kind": "instrument", "name": "VI"})).unwrap();
    h.state_mut().run("plugins.set_hidden", json!({"plugin": "subtractive_synth", "value": true})).unwrap();
    h.state_mut().run("track.height", json!({"tracks": ["VI"], "height": "medium"})).unwrap();
    h.state_mut().run("view.scroll_into_view", json!({"track": "VI"})).unwrap();
    for _ in 0..6 {
        step(&mut h);
    }

    let slot = h.get_by_label("Insert A for VI").rect();
    press(&mut h, slot.center(), PointerButton::Secondary, Modifiers::NONE);
    let instruments = h.get_by_label("Instruments").rect().center();
    h.state_mut().synthetic.push(Event::PointerMoved(instruments));
    for _ in 0..10 {
        step(&mut h);
    }
    assert!(h.query_by_label("Drum Synth").is_some(), "the visible instruments are listed");
    assert!(h.query_by_label("Subtractive Synth").is_none(), "the hidden one is not");
}

/// Short tracks draw insert slots as squares that still open, bypass, open the slot panel and the quick menu.
#[test]
fn short_tracks_show_insert_slots_as_squares() {
    let (mut h, kick, row) = harness("Kick", "small", "view.edit_inserts_ae");
    let square = |i: usize| pos2(row[0] + HEADER_W + 9.0 + i as f32 * 14.0, row[1] + 8.5);

    click(&mut h, square(1));
    assert!(h.state().ui.plugin_windows.contains(&(kick, 1)));

    press(&mut h, square(0), PointerButton::Primary, CMD);
    assert!(bypassed(&h, 0));

    click(&mut h, square(4));
    assert_eq!(h.state().plugin_slot.slot, Some((kick, 4)), "a click opens the slot panel for the square");
    h.state_mut().ui.show_plugin_slot = false;
    step(&mut h);
    press(&mut h, square(4), PointerButton::Secondary, Modifiers::NONE);
    let plugin = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap();
    assert!(h.query_by_label(&format!("{:?}", plugin.category)).is_some());
}

/// A plugin's parameter submenu in the track view selector is a bounded scroll list, so a
/// parameter near the end of a long table stays reachable (the #1703 review's window-height case).
#[test]
fn a_long_param_submenu_scrolls_to_its_last_item() {
    let size = vec2(1600.0, 420.0);
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("view.edit_inserts_ae", json!({})).unwrap();
    app.run("track.height", json!({"tracks": ["Kick"], "height": "medium"})).unwrap();
    let id = app.engine.session().track_by_name("Kick").unwrap().id;
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(size).build_ui_state(
        |ui, app: &mut SoundApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    for _ in 0..6 {
        step(&mut h);
    }
    let row = h.state().edit_layout.rows.iter().find(|(t, _)| *t == id.0).map(|(_, r)| *r).unwrap();
    let last = soundcraft_dsp::plugin_info("eq_7band").unwrap().params.last().unwrap().name;

    click(&mut h, pos2(row[0] + 69.5, row[1] + 47.5));
    let item = h.get_by_label("EQ 7-Band").rect().center();
    h.state_mut().synthetic.push(Event::PointerMoved(item));
    for _ in 0..6 {
        step(&mut h);
    }
    let bottom = |h: &Harness<'_, SoundApp>| h.query_by_label_contains(last).map(|n| n.rect().bottom());
    assert!(bottom(&h).is_none_or(|b| b > size.y), "`{last}` starts out of view: {bottom:?}", bottom = bottom(&h));

    // Scroll inside the submenu, whose first row is the pointer's hover target.
    let over = h.get_by_label("Input").rect().center();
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
    for _ in 0..6 {
        step(&mut h);
    }
    assert!(bottom(&h).is_some_and(|b| b <= size.y), "scrolling the submenu brings `{last}` into view");

    let at = h.get_by_label(last).rect().center();
    click(&mut h, at);
    assert_eq!(kick(&h).view, format!("plugin:a:{}", soundcraft_dsp::plugin_info("eq_7band").unwrap().params.last().unwrap().id));
}

#[test]
fn hosted_param_menu_lists_only_automatable_params() {
    crate::track_preset_state::install_clap_fixture();
    let (mut h, kick_id, row) = harness("Kick", "medium", "view.edit_inserts_ae");
    h.state_mut().engine.session_mut().track_mut(kick_id).unwrap().mixer.inserts[0] = Some(Insert::new("clap:org.soundcraft.test.gain"));
    for _ in 0..6 {
        step(&mut h);
    }

    click(&mut h, pos2(row[0] + 69.5, row[1] + 47.5));
    let item = h.get_by_label("Fixture Gain").rect().center();
    h.state_mut().synthetic.push(Event::PointerMoved(item));
    for _ in 0..6 {
        step(&mut h);
    }
    assert!(h.query_by_label("Gain").is_some());
    assert!(h.query_by_label("Mode").is_none());

    let gain = h.get_by_label("Gain").rect().center();
    click(&mut h, gain);
    assert_eq!(kick(&h).view, "plugin:a:7");
    for _ in 0..6 {
        step(&mut h);
    }
    let shown = h.get_by_role_and_label(Role::ComboBox, "Track view for Kick").value();
    assert!(shown.as_deref().is_some_and(|v| v.starts_with("Gain") && v.contains("Insert A")), "the selector names the knob, not its id: {shown:?}");
}

#[test]
fn the_views_menu_stays_open_until_a_click_elsewhere() {
    let (mut h, _, _) = harness("Kick", "medium", "view.edit_inserts_ae");
    let views = h.get_by_label("Views").rect().center();
    click(&mut h, views);
    for column in ["Sends A-E", "I/O"] {
        let item = h.get_by_label(column).rect().center();
        click(&mut h, item);
    }
    let edit = &h.state().engine.session().edit;
    assert!(edit.flag("edit_view.sends_ae") && edit.flag("edit_view.io"));
    click(&mut h, pos2(800.0, 990.0));
    assert!(h.query_by_label("Sends A-E").is_none());
}

#[test]
fn the_io_columns_route_menus_stay_open_while_searching() {
    let (mut h, _, row) = harness("Kick", "medium", "view.edit_io");
    click(&mut h, pos2(row[0] + HEADER_W + 40.0, row[1] + 29.5));
    let first = h.get_by_label("no output").rect();
    let search = h
        .query_all_by_role(egui::accesskit::Role::TextInput)
        .map(|node| node.rect())
        .filter(|r| r.max.y <= first.min.y && r.x_range().contains(first.center().x))
        .max_by(|a, b| a.min.y.total_cmp(&b.min.y))
        .unwrap()
        .center();
    click(&mut h, search);
    assert!(h.query_by_label("no output").is_some(), "a click in the menu's search closed the Output menu");
}

/// Check the momentary volume and ordinary pan popup at the current row height.
fn assert_io_readout_interactions(h: &mut Harness<'_, SoundApp>, height: &str, volume: Rect, pan: Rect) {
    // The volume fader is visible while the primary button is held.
    let pos = volume.center();
    let modifiers = Modifiers::NONE;
    h.state_mut()
        .synthetic
        .extend([Event::PointerMoved(pos), Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers }]);
    for _ in 0..6 {
        step(h);
    }
    assert!(h.query_by_role_and_label(egui::accesskit::Role::Slider, "Kick level").is_some(), "the {height} volume readout did not open");
    assert_eq!(kick(h).mixer.volume_db, -3.0);
    h.state_mut().synthetic.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers });
    for _ in 0..6 {
        step(h);
    }
    assert!(h.query_by_role_and_label(egui::accesskit::Role::Slider, "Kick level").is_none());

    click(h, pan.center());
    assert!(egui::Popup::is_any_open(&h.ctx), "the {height} pan readout did not open");
    click(h, pos2(800.0, 990.0));
    assert!(!egui::Popup::is_any_open(&h.ctx));
}

/// A shorter header folds its controls together instead of dropping them: the keys move beside the name on the
/// shortest tracks, and the view and automation mode stay for as long as there is a second row.
#[test]
fn a_shorter_track_header_folds_its_controls_together() {
    const KEYS: [&str; 4] = ["Record enable for Kick", "Input monitoring for Kick", "Solo for Kick", "Mute for Kick"];
    const SELECTORS: [&str; 2] = ["Track view for Kick", "Automation mode for Kick"];
    for (height, selectors) in [(json!("micro"), false), (json!("mini"), false), (json!("small"), true), (json!(75), true), (json!("medium"), true)] {
        let (mut h, id, _) = harness("Kick", "medium", "view.edit_io");
        h.state_mut().run("track.height", json!({"tracks": [id.0], "height": height})).unwrap();
        for _ in 0..4 {
            step(&mut h);
        }
        let row = h.state().edit_layout.rows.iter().find(|(t, _)| *t == id.0).unwrap().1;
        let header = Rect::from_min_max(pos2(row[0], row[1]), pos2(row[0] + HEADER_W, row[3]));
        let name = h.get_by_label("Kick track name").rect();
        let mut shown: Vec<Rect> = KEYS.iter().map(|key| h.get_by_label(key).rect()).collect();
        assert_eq!(shown[0].min.y < name.max.y, !selectors, "{height}: the keys sit beside the name only without a second row");
        for label in SELECTORS {
            let selector = h.query_by_label(label);
            assert_eq!(selector.is_some(), selectors, "{height}: {label}");
            shown.extend(selector.map(|s| s.rect()));
        }
        shown.push(name);
        for (i, a) in shown.iter().enumerate() {
            assert!(header.expand(0.1).contains_rect(*a), "{height}: {a:?} leaves {header:?}");
            assert!(shown[..i].iter().all(|b| !a.shrink(0.1).intersects(*b)), "{height}: {a:?} covers another control");
        }

        click(&mut h, shown[3].center());
        assert!(kick(&h).mixer.mute, "{height}: the mute key works");
        if selectors {
            click(&mut h, shown[5].center());
            let write = h.get_by_label("write").rect().center();
            click(&mut h, write);
            assert_eq!(kick(&h).mixer.automation_mode.label(), "write", "{height}");
        }
    }
}

/// The playlists stay in reach where a short track's keys take the place of the Playlists button.
#[test]
fn a_tracks_playlists_can_be_picked_at_every_height() {
    for height in ["micro", "mini", "small", "medium"] {
        let (mut h, id, _) = harness("Kick", height, "view.edit_io");
        for (command, params) in [("playlist_new", json!({"track": id.0})), ("playlist_select", json!({"track": id.0, "index": 0}))] {
            h.state_mut().run(&format!("track.{command}"), params).unwrap();
        }
        for _ in 0..4 {
            step(&mut h);
        }
        let options = h.get_by_label("Track options for Kick").rect().center();
        click(&mut h, options);
        let playlists = h.get_by_role_and_label(Role::Button, "Playlists").rect().center();
        click(&mut h, playlists);
        assert_eq!(kick(&h).active_playlist, 0, "{height}");
        let second = kick(&h).playlists[1].name.clone();
        let choice = h.get_by_label(&second).rect().center();
        click(&mut h, choice);
        assert_eq!(kick(&h).active_playlist, 1, "{height}");
    }
}

/// The view and the timebase stay in reach where a short track has no room for their controls.
#[test]
fn a_short_tracks_view_and_timebase_are_in_its_options() {
    for height in ["micro", "mini"] {
        let (mut h, _, _) = harness("Kick", height, "view.edit_io");
        let ticks = kick(&h).ticks_timebase;
        for (menu, item) in [("Track View", "volume"), ("Timebase", if ticks { "Samples" } else { "Ticks" })] {
            for label in ["Track options for Kick", menu, item] {
                let at = h.get_by_label(label).rect().center();
                click(&mut h, at);
            }
        }
        assert_eq!(kick(&h).view, "volume", "{height}");
        assert_ne!(kick(&h).ticks_timebase, ticks, "{height}");
    }
}

/// Tab goes through a header's controls as they sit on the screen: row by row, left to right.
#[test]
fn tab_follows_a_headers_controls_as_they_sit() {
    for height in [json!("mini"), json!("small"), json!(75), json!("medium"), json!("large")] {
        let (mut h, id, _) = harness("Kick", "medium", "view.edit_io");
        h.state_mut().run("track.height", json!({"tracks": [id.0], "height": height})).unwrap();
        for _ in 0..4 {
            step(&mut h);
        }
        let row = h.state().edit_layout.rows.iter().find(|(t, _)| *t == id.0).unwrap().1;
        let header = Rect::from_min_max(pos2(row[0], row[1]), pos2(row[0] + HEADER_W, row[3]));
        h.get_by_label("Kick track name").focus();
        let mut stops: Vec<Rect> = Vec::new();
        loop {
            step(&mut h);
            step(&mut h);
            let focused = h.ctx.memory(|m| m.focused()).expect("a focused control");
            let rect = h.ctx.read_response(focused).expect("the focused control").rect;
            if !header.contains(rect.center()) || stops.contains(&rect) {
                break;
            }
            stops.push(rect);
            h.key_press(egui::Key::Tab);
        }
        assert!(stops.len() > 4, "{height}: {stops:?}");
        for pair in stops.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let same_row = a.y_range().contains(b.center().y);
            assert!(if same_row { b.min.x > a.min.x } else { b.min.y > a.min.y }, "{height}: Tab goes back from {a:?} to {b:?}");
        }
    }
}

#[test]
fn small_edit_io_keeps_routes_and_readouts_usable() {
    for height in ["small", "medium"] {
        let (mut h, id, row) = harness("Kick", height, "view.edit_io");
        h.state_mut().run("track.input", json!({"track": id.0, "input": "In 2"})).unwrap();
        h.state_mut().run("mix.pan", json!({"track": id.0, "pan": 0.5})).unwrap();
        for _ in 0..4 {
            step(&mut h);
        }

        let input = h.get_by_label("Input for Kick").rect();
        let output = h.get_by_label("Output for Kick").rect();
        let window = h.get_by_label("Output window for Kick").rect();
        let volume = h.get_by_label("Kick volume -3.0").rect();
        let pan = h.get_by_label("Kick pan 50>").rect();
        let track_row = Rect::from_min_max(pos2(row[0], row[1]), pos2(row[2], row[3]));
        assert!([input, output, window, volume, pan].iter().all(|rect| track_row.contains_rect(*rect)));
        if height == "small" {
            assert_eq!(input.y_range(), output.y_range());
            assert!(input.max.x < output.min.x);
        } else {
            assert_eq!(input.min.x, output.min.x);
            assert!(input.max.y < output.min.y);
        }
        assert_eq!(output.y_range(), window.y_range());
        assert!(output.max.x <= window.min.x && output.max.y < volume.min.y && volume.max.y < pan.min.y);

        assert_io_readout_interactions(&mut h, height, volume, pan);

        assert_ne!(kick(&h).mixer.input, Route::None);
        assert_ne!(kick(&h).mixer.output, Route::None);
        click(&mut h, input.center());
        let unset_input = h.get_by_label("no input").rect().center();
        assert!(h.query_by_label("no output").is_none());
        click(&mut h, unset_input);
        assert_eq!(kick(&h).mixer.input, Route::None);

        click(&mut h, output.center());
        let unset_output = h.get_by_label("no output").rect().center();
        assert!(h.query_by_label("no input").is_none());
        click(&mut h, unset_output);
        assert_eq!(kick(&h).mixer.output, Route::None);
        assert_eq!(h.state().ui.output_window, None);

        press(&mut h, volume.center(), PointerButton::Primary, ALT);
        press(&mut h, pan.center(), PointerButton::Primary, ALT);
        assert_eq!(kick(&h).mixer.volume_db, 0.0);
        assert_eq!(kick(&h).mixer.pan, [0.0]);

        click(&mut h, window.center());
        assert_eq!(h.state().ui.output_window, Some(id));
        assert_eq!(h.state().ui.window, MainWindow::Edit);
        assert!(h.query_by_label("Kick output level").is_some());
        assert!(h.query_by_role_and_label(egui::accesskit::Role::Button, "no output").is_none());
    }
}

#[test]
fn fractional_scroll_keeps_the_small_track_readouts() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Lead-in"})).unwrap();
    app.run("track.new", json!({"name": "Witness"})).unwrap();
    app.run("track.new", json!({"name": "Filler", "count": 24})).unwrap();
    let (mut h, id, _) = header_harness(app, "Witness", "small", "view.edit_io");
    let row_rect = |h: &Harness<'_, SoundApp>| {
        let [x0, y0, x1, y1] = h.state().edit_layout.rows.iter().find(|(track, _)| *track == id.0).unwrap().1;
        Rect::from_min_max(pos2(x0, y0), pos2(x1, y1))
    };
    let top = h.state().edit_layout.timeline[1];
    let nominal = h.state().engine.session().track(id).unwrap().height.points();
    // Across a power of two, the bottom edge has fewer representable positions than the top.
    let boundary = (top + 32.0).log2().ceil().exp2();
    let target = boundary - 16.0;
    h.state_mut().run("track.height", json!({"tracks": ["Lead-in"], "height": (target - top + 8.0).round()})).unwrap();
    step(&mut h);
    let at_zero = row_rect(&h).top();
    let row = (1..=8)
        .find_map(|ulp| {
            let y = f32::from_bits(target.to_bits() + ulp);
            h.state_mut().edit_layout.scroll_y = at_zero - y;
            step(&mut h);
            let row = row_rect(&h);
            (row.height() < nominal).then_some(row)
        })
        .expect("fractional scrolling should produce an actual row slightly shorter than its configured height");
    let layout = &h.state().edit_layout;
    assert!(layout.scroll_y > 0.0 && layout.scroll_y.fract() != 0.0);
    assert!(row.top() > top && row.bottom() < layout.timeline[3] && nominal - row.height() < 0.01);

    let input = h.get_by_label("Input for Witness").rect();
    let output = h.get_by_label("Output for Witness").rect();
    let window = h.get_by_label("Output window for Witness").rect();
    let volume = h.get_by_label_contains("Witness volume").rect();
    let pan = h.get_by_label_contains("Witness pan").rect();
    assert!([input, output, window, volume, pan].iter().all(|r| row.contains_rect(*r)));
    assert_eq!(input.y_range(), output.y_range());
    assert_eq!(output.y_range(), window.y_range());
    assert!(input.max.x < output.min.x && output.max.x <= window.min.x);
    assert!(output.max.y < volume.min.y && volume.max.y < pan.min.y);
}

#[test]
fn small_edit_io_paints_default_route_names_in_full() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let cases = [("Stereo", "audio", "In 1-2"), ("Return", "aux", "no input"), ("Keys", "midi", "All MIDI")];
    for (name, kind, _) in cases {
        app.run("track.new", json!({"name": name, "kind": kind, "format": "stereo"})).unwrap();
        app.run("track.height", json!({"tracks": [name], "height": "small"})).unwrap();
    }
    let (mut h, id, _) = header_harness(app, "Stereo", "small", "view.edit_io");
    let main = h.state().engine.session().outputs.first().map_or("Out 1-2", |output| output.name.as_str());
    for (name, _, input) in cases {
        for (direction, expected) in [("Input", input), ("Output", main)] {
            let selector_label = format!("{direction} for {name}");
            let selector = h.get_by_label(&selector_label);
            assert!(selector.value().is_some_and(|value| value == expected));
            let target = selector.rect();
            let (label, clip) = h
                .output()
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(label) if label.galley.text() == expected && target.contains(label.visual_bounding_rect().center()) => {
                        Some((label, shape.clip_rect))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing painted {direction} for {name}: {expected}"));
            assert!(!label.galley.elided && clip.contains_rect(label.visual_bounding_rect()), "{name} {direction} is clipped: {expected}");
        }
    }

    // Longer routes can be elided in the split row, but both common names remain available to
    // assistive technology and on hover without taking the separate Output window button.
    h.state_mut().engine.session_mut().add_bus("Drum Bus", soundcraft_model::ChannelFormat::Stereo);
    for route in ["no output", "Drum Bus"] {
        h.state_mut().run("track.output", json!({"track": id.0, "output": route})).unwrap();
        h.hover_at(pos2(800.0, 990.0));
        step(&mut h);
        let selector = h.get_by_label("Output for Stereo");
        assert!(selector.value().is_some_and(|value| value == route));
        let target = selector.rect();
        h.hover_at(target.center());
        for _ in 0..8 {
            step(&mut h);
        }
        assert!(
            h.output().shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(label)
                if label.galley.job.text == route && !label.galley.elided
                    && !target.contains(label.visual_bounding_rect().center()))
            }),
            "no complete tooltip for {route}"
        );
    }
}

#[test]
fn edit_io_preserves_small_master_and_mini_audio_controls() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"kind": "master", "name": "Main"})).unwrap();
    let (mut h, master, _) = header_harness(app, "Main", "small", "view.edit_io");
    assert!(h.query_by_label("Input for Main").is_none());
    let output = h.get_by_label("Output for Main").rect();
    let window = h.get_by_label("Output window for Main").rect();
    let volume = h.get_by_label_contains("Main volume").rect();
    assert!(output.max.x <= window.min.x && output.max.y < volume.min.y);
    click(&mut h, window.center());
    assert_eq!(h.state().ui.output_window, Some(master));

    let (h, _, _) = harness("Kick", "mini", "view.edit_io");
    assert!(h.query_by_label("Input for Kick").is_some());
    assert!(h.query_by_label("Output for Kick").is_none());
    assert!(h.query_by_label("Output window for Kick").is_none());
    assert!(h.query_by_label_contains("Kick volume").is_none());
    assert!(h.query_by_label_contains("Kick pan").is_none());
}

/// #2017: a send's letter picks its destination; its name, like its fader icon, opens its level.
#[test]
fn a_sends_letter_picks_its_destination_and_its_name_opens_its_level() {
    let (mut h, snare, row) = harness("Snare", "medium", "view.edit_sends_ae");
    let send_a = |x: f32| pos2(row[0] + HEADER_W + x, row[1] + 8.5);

    // The letter, at the slot's left, picks the destination.
    let slot = h.get_by_label("a, Send A for Snare").rect();
    click(&mut h, pos2(slot.min.x + 4.0, slot.center().y));
    assert!(h.query_by_label("DESTINATION").is_some());
    assert_eq!(h.state().ui.send_window, None);
    click(&mut h, pos2(800.0, 990.0));

    // The right of the name opens the level.
    click(&mut h, send_a(50.0));
    assert_eq!(h.state().ui.send_window, Some((snare, 0)));
    assert!(h.query_by_label("DESTINATION").is_none());

    // So does the fader icon; a second click closes the window.
    click(&mut h, send_a(65.5));
    assert_eq!(h.state().ui.send_window, None);
}

/// The I/O column's "vol" and "pan" rows, for a track whose row is `row`.
fn vol_at(row: [f32; 4]) -> Pos2 {
    pos2(row[0] + HEADER_W + 40.0, row[1] + 52.5)
}

fn pan_at(row: [f32; 4]) -> Pos2 {
    pos2(row[0] + HEADER_W + 40.0, row[1] + 66.5)
}

fn undo_steps(h: &Harness<'_, SoundApp>) -> usize {
    h.state().engine.undo_history().len()
}

fn track(h: &Harness<'_, SoundApp>, name: &str) -> Track {
    h.state().engine.session().track_by_name(name).cloned().unwrap()
}

/// The open popup (the only foreground layer while one is open).
fn popup_rect(h: &Harness<'_, SoundApp>) -> Rect {
    let rects: Vec<Rect> = h.ctx.memory(|m| {
        m.areas().visible_layer_ids().into_iter().filter(|l| l.order == egui::Order::Foreground).filter_map(|l| m.area_rect(l.id)).collect()
    });
    assert_eq!(rects.len(), 1, "expected exactly one popup, found {}", rects.len());
    rects[0]
}

/// Press at `from`, drag to `to` in four moves and release. `during` runs after each move, button down.
fn drag(h: &mut Harness<'_, SoundApp>, from: Pos2, to: Pos2, mut during: impl FnMut(&mut Harness<'_, SoundApp>)) {
    let modifiers = Modifiers::NONE;
    h.state_mut()
        .synthetic
        .extend([Event::PointerMoved(from), Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers }]);
    for _ in 0..6 {
        step(h);
    }
    for i in 1..=4 {
        h.state_mut().synthetic.push(Event::PointerMoved(from + (to - from) * (i as f32 / 4.0)));
        for _ in 0..3 {
            step(h);
        }
        during(h);
    }
    h.state_mut().synthetic.push(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers });
    for _ in 0..6 {
        step(h);
    }
}

#[test]
fn alt_click_on_the_io_readouts_resets_volume_and_pan() {
    let (mut h, id, row) = harness("Kick", "medium", "view.edit_io");
    h.state_mut().run("mix.pan", json!({"track": id.0, "pan": 0.5})).unwrap();
    assert!(kick(&h).mixer.volume_db != 0.0 && kick(&h).mixer.pan == [0.5]);
    let before = undo_steps(&h);

    press(&mut h, vol_at(row), PointerButton::Primary, ALT);
    assert_eq!(kick(&h).mixer.volume_db, 0.0);
    press(&mut h, pan_at(row), PointerButton::Primary, ALT);
    assert_eq!(kick(&h).mixer.pan, [0.0]);

    assert_eq!(undo_steps(&h), before + 2, "each reset is one undo step");
    assert!(!egui::Popup::is_any_open(&h.ctx), "an Alt-click opened a popup instead of resetting");
}

#[test]
fn alt_click_shows_unity_on_a_stopped_read_track_already_stored_at_unity() {
    let (mut h, id, row) = harness("Kick", "medium", "view.edit_io");
    h.state_mut().run("mix.volume", json!({"track": id.0, "db": 0.0})).unwrap();
    h.state_mut().run("mix.automation_mode", json!({"track": id.0, "mode": "read"})).unwrap();
    h.state_mut().run("automation.set_point", json!({"track": id.0, "param": "volume", "at": 0, "value": -12.0})).unwrap();
    h.run_steps(3);
    assert!(h.query_by_label("Kick volume -12.0").is_some());
    press(&mut h, vol_at(row), PointerButton::Primary, ALT);
    assert!(h.query_by_label("Kick volume 0.0").is_some());
    assert_eq!(kick(&h).lane(&AutoParam::Volume).unwrap().value_at(0, 0.0), -12.0);
}

#[test]
fn alt_click_on_a_stereo_tracks_pan_resets_both_panners_in_one_step() {
    let (mut h, id, row) = harness("Pad", "medium", "view.edit_io");
    for (index, pan) in [(0, -0.25), (1, 0.75)] {
        h.state_mut().run("mix.pan", json!({"track": id.0, "pan": pan, "index": index})).unwrap();
    }
    assert_eq!(track(&h, "Pad").mixer.pan, [-0.25, 0.75]);
    let before = undo_steps(&h);

    press(&mut h, pan_at(row), PointerButton::Primary, ALT);
    assert_eq!(track(&h, "Pad").mixer.pan, [-1.0, 1.0], "a stereo track goes back to hard left and right, like a new one");
    assert_eq!(undo_steps(&h), before + 1);
    assert!(!egui::Popup::is_any_open(&h.ctx));
}

/// A volume press follows the original pointer without changing the value on press.
#[test]
fn holding_the_volume_readout_moves_a_temporary_fader_in_one_undo_step() {
    let (mut h, id, row) = harness("Kick", "medium", "view.edit_io");
    let db = kick(&h).mixer.volume_db;
    let before = undo_steps(&h);
    let edit = h.state().engine.session().edit.clone();
    let from = vol_at(row);
    let modifiers = Modifiers::NONE;
    h.state_mut()
        .synthetic
        .extend([Event::PointerMoved(from), Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers }]);
    for _ in 0..6 {
        step(&mut h);
    }
    assert!(h.query_by_role_and_label(egui::accesskit::Role::Slider, "Kick level").is_some(), "press did not show the fader");
    assert_eq!(kick(&h).mixer.volume_db, db);
    assert_eq!(undo_steps(&h), before);
    let to = from - vec2(0.0, 60.0);
    for i in 1..=4 {
        h.state_mut().synthetic.push(Event::PointerMoved(from + (to - from) * (i as f32 / 4.0)));
        for _ in 0..6 {
            step(&mut h);
        }
    }
    assert!(matches!(h.state().gesture, Some(Gesture::Fader { track, .. }) if track == id));
    assert!(kick(&h).mixer.volume_db > db);
    assert_eq!(undo_steps(&h), before + 1);
    h.state_mut().synthetic.push(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers });
    for _ in 0..6 {
        step(&mut h);
    }
    assert!(h.query_by_role_and_label(egui::accesskit::Role::Slider, "Kick level").is_none(), "release left the fader open");
    assert!(h.state().gesture.is_none());
    let after = h.state().engine.session().edit.clone();
    assert!(after.selection == edit.selection && after.selected_tracks == edit.selected_tracks);
    h.state_mut().engine.undo();
    assert_eq!(kick(&h).mixer.volume_db, db);
}

#[test]
fn motion_within_click_tolerance_does_not_move_the_volume() {
    let (mut h, _, row) = harness("Kick", "medium", "view.edit_io");
    let db = kick(&h).mixer.volume_db;
    let before = undo_steps(&h);
    let from = vol_at(row);
    let tolerance = h.ctx.options(|o| o.input_options.max_click_dist);
    let held = from - vec2(0.0, tolerance / 2.0);
    let release = from - vec2(0.0, tolerance);
    let modifiers = Modifiers::NONE;
    h.input_mut().events.extend([
        Event::PointerMoved(from),
        Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers },
        Event::PointerMoved(held),
    ]);
    step(&mut h);
    h.input_mut().events.push(Event::PointerMoved(from));
    step(&mut h);
    h.input_mut().events.push(Event::PointerMoved(held));
    step(&mut h);
    assert_eq!(kick(&h).mixer.volume_db, db);
    assert!(h.state().gesture.is_none());
    h.input_mut().events.extend([
        Event::PointerButton { pos: release, button: PointerButton::Primary, pressed: false, modifiers },
        Event::PointerMoved(from - vec2(0.0, tolerance * 10.0)),
    ]);
    step(&mut h);
    assert_eq!(kick(&h).mixer.volume_db, db);
    assert_eq!(undo_steps(&h), before);
    assert!(h.query_by_role_and_label(Role::Slider, "Kick level").is_none());
}

#[test]
fn queued_release_uses_its_final_position_and_ignores_later_motion() {
    let (mut h, _, row) = harness("Kick", "medium", "view.edit_io");
    let db = kick(&h).mixer.volume_db;
    let before = undo_steps(&h);
    let from = vol_at(row);
    let release = from - vec2(0.0, 60.0);
    let modifiers = Modifiers::NONE;
    h.input_mut()
        .events
        .extend([Event::PointerMoved(from), Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers }]);
    step(&mut h);
    assert!(h.query_by_role_and_label(egui::accesskit::Role::Slider, "Kick level").is_some());
    h.input_mut().events.extend([
        Event::PointerMoved(release),
        Event::PointerButton { pos: release, button: PointerButton::Primary, pressed: false, modifiers },
        Event::PointerMoved(from - vec2(0.0, 120.0)),
    ]);
    step(&mut h);
    let height = soundcraft_ui_egui::widgets::fader_slot(Rect::from_min_size(pos2(0.0, 0.0), vec2(56.0, 170.0))).height();
    let expected = soundcraft_model::fader_pos_to_db((soundcraft_model::fader_db_to_pos(db) + 60.0 / height).clamp(0.0, 1.0)).clamp(-144.0, 12.0);
    assert!((kick(&h).mixer.volume_db - expected).abs() < 0.0001);
    assert_eq!(undo_steps(&h), before + 1);
    assert!(h.query_by_role_and_label(egui::accesskit::Role::Slider, "Kick level").is_none());
    for _ in 0..3 {
        step(&mut h);
    }
    assert!((kick(&h).mixer.volume_db - expected).abs() < 0.0001);
    h.state_mut().engine.undo();
    assert_eq!(kick(&h).mixer.volume_db, db);
}

/// The level a drag of `rise` points upward from `db` reaches.
fn raised(db: f32, rise: f32) -> f32 {
    let height = soundcraft_ui_egui::widgets::fader_slot(Rect::from_min_size(pos2(0.0, 0.0), vec2(56.0, 170.0))).height();
    soundcraft_model::fader_pos_to_db((soundcraft_model::fader_db_to_pos(db) + rise / height).clamp(0.0, 1.0)).clamp(-144.0, 12.0)
}

#[test]
fn a_lifted_finger_keeps_its_final_position_when_the_pointer_leaves_with_the_release() {
    let (mut h, _, row) = harness("Kick", "medium", "view.edit_io");
    let db = kick(&h).mixer.volume_db;
    let from = vol_at(row);
    let (held, lifted) = (from - vec2(0.0, 30.0), from - vec2(0.0, 70.0));
    let modifiers = Modifiers::NONE;
    h.input_mut()
        .events
        .extend([Event::PointerMoved(from), Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers }]);
    step(&mut h);
    h.input_mut().events.push(Event::PointerMoved(held));
    step(&mut h);
    // A touch end: the release at a position the finger never reported before, then the pointer is gone.
    h.input_mut()
        .events
        .extend([Event::PointerButton { pos: lifted, button: PointerButton::Primary, pressed: false, modifiers }, Event::PointerGone]);
    step(&mut h);
    assert!((kick(&h).mixer.volume_db - raised(db, 70.0)).abs() < 0.0001, "the level follows the lift position");
    assert!(h.query_by_role_and_label(Role::Slider, "Kick level").is_none());
    assert!(h.state().gesture.is_none());
}

#[test]
fn a_drag_first_recognised_at_its_release_is_written_as_touch_automation() {
    let (mut h, id, row) = harness("Kick", "medium", "view.edit_io");
    h.state_mut().run("mix.automation_mode", json!({"track": id.0, "mode": "touch"})).unwrap();
    h.state_mut().engine.transport.playing = true;
    let from = vol_at(row);
    let release = from - vec2(0.0, 60.0);
    let modifiers = Modifiers::NONE;
    let play = |h: &mut Harness<'_, SoundApp>| {
        h.state_mut().engine.transport.position += 4800;
        step(h);
    };
    h.input_mut()
        .events
        .extend([Event::PointerMoved(from), Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers }]);
    play(&mut h);
    h.input_mut()
        .events
        .extend([Event::PointerMoved(release), Event::PointerButton { pos: release, button: PointerButton::Primary, pressed: false, modifiers }]);
    play(&mut h);
    let level = kick(&h).mixer.volume_db;
    for _ in 0..4 {
        play(&mut h);
    }
    h.state_mut().engine.transport.playing = false;
    step(&mut h);
    let lane = kick(&h).lane(&AutoParam::Volume).cloned().expect("the ride made a lane");
    assert!(lane.points.iter().any(|p| (p.value - level).abs() < 0.0001), "the lane holds the level the drag ended on");
}

#[test]
fn a_press_in_the_frame_that_releases_a_drag_starts_a_second_drag_and_undo_step() {
    let (mut h, _, row) = harness("Kick", "medium", "view.edit_io");
    let db = kick(&h).mixer.volume_db;
    let before = undo_steps(&h);
    let from = vol_at(row);
    let (first, second) = (from - vec2(0.0, 40.0), from - vec2(0.0, 30.0));
    let modifiers = Modifiers::NONE;
    let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers };
    h.input_mut().events.extend([Event::PointerMoved(from), button(from, true)]);
    step(&mut h);
    h.input_mut().events.push(Event::PointerMoved(from - vec2(0.0, 20.0)));
    step(&mut h);
    // The release carries the rest of the first drag; the next press, back on the readout, comes in the same pass.
    h.input_mut().events.extend([Event::PointerMoved(first), button(first, false), Event::PointerMoved(from), button(from, true)]);
    step(&mut h);
    let after_first = kick(&h).mixer.volume_db;
    assert!((after_first - raised(db, 40.0)).abs() < 0.0001, "the release position sets the first drag's level");
    assert_eq!(undo_steps(&h), before + 1);
    assert!(h.query_by_role_and_label(Role::Slider, "Kick level").is_some(), "the second press shows the fader");
    h.input_mut().events.push(Event::PointerMoved(second));
    step(&mut h);
    assert!((kick(&h).mixer.volume_db - raised(after_first, 30.0)).abs() < 0.0001, "the second press adjusts the level");
    assert_eq!(undo_steps(&h), before + 2, "each drag is an undo step of its own");
    h.input_mut().events.push(button(second, false));
    step(&mut h);
    assert_eq!(undo_steps(&h), before + 2);
    assert!(h.state_mut().engine.undo());
    assert!((kick(&h).mixer.volume_db - after_first).abs() < 0.0001);
    assert!(h.state_mut().engine.undo());
    assert_eq!(kick(&h).mixer.volume_db, db);
}

#[test]
fn other_buttons_and_lost_pointer_do_not_move_the_volume() {
    let (mut h, _, row) = harness("Kick", "medium", "view.edit_io");
    let db = kick(&h).mixer.volume_db;
    let before = undo_steps(&h);
    let from = vol_at(row);
    press(&mut h, from, PointerButton::Secondary, Modifiers::NONE);
    assert_eq!(kick(&h).mixer.volume_db, db);
    assert!(h.query_by_role_and_label(egui::accesskit::Role::Slider, "Kick level").is_none());
    h.state_mut().synthetic.extend([
        Event::PointerMoved(from),
        Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
    ]);
    for _ in 0..6 {
        step(&mut h);
    }
    h.state_mut().synthetic.push(Event::PointerGone);
    for _ in 0..6 {
        step(&mut h);
    }
    h.state_mut().synthetic.push(Event::PointerMoved(from - vec2(0.0, 60.0)));
    for _ in 0..6 {
        step(&mut h);
    }
    assert_eq!(kick(&h).mixer.volume_db, db);
    assert_eq!(undo_steps(&h), before);
    assert!(h.query_by_role_and_label(egui::accesskit::Role::Slider, "Kick level").is_none());
    h.state_mut().synthetic.push(Event::PointerButton {
        pos: from - vec2(0.0, 60.0),
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    for _ in 0..6 {
        step(&mut h);
    }
}

#[test]
fn queued_pointer_or_focus_loss_cancels_even_if_the_pointer_returns_in_the_same_frame() {
    for loss in [Event::PointerGone, Event::WindowFocused(false)] {
        let (mut h, _, row) = harness("Kick", "medium", "view.edit_io");
        let db = kick(&h).mixer.volume_db;
        let before = undo_steps(&h);
        let from = vol_at(row);
        h.state_mut().synthetic.extend([
            Event::PointerMoved(from),
            Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
        ]);
        // Let synthetic-input exclusivity expire before queuing a single raw frame.
        for _ in 0..15 {
            step(&mut h);
        }
        assert!(h.query_by_role_and_label(egui::accesskit::Role::Slider, "Kick level").is_some());
        let to = from - vec2(0.0, 60.0);
        h.input_mut().events.extend([loss, Event::WindowFocused(true), Event::PointerMoved(to)]);
        step(&mut h);
        assert_eq!(kick(&h).mixer.volume_db, db);
        assert_eq!(undo_steps(&h), before);
        assert!(h.query_by_role_and_label(egui::accesskit::Role::Slider, "Kick level").is_none());
        h.input_mut().events.push(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        step(&mut h);
    }
}

#[test]
fn double_clicking_volume_opens_the_editable_popup() {
    let (mut h, _, row) = harness("Kick", "medium", "view.edit_io");
    let db = kick(&h).mixer.volume_db;
    let pos = vol_at(row);
    let modifiers = Modifiers::NONE;
    h.input_mut().events.push(Event::PointerMoved(pos));
    // Model four consecutive input frames at 60 Hz so the releases are within the double-click interval.
    for pressed in [true, false, true, false] {
        h.input_mut().time = Some(h.ctx.input(|i| i.time) + 1.0 / 60.0);
        h.input_mut().events.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers });
        step(&mut h);
        if pressed {
            assert!(h.query_by_role_and_label(Role::Slider, "Kick level").is_some());
        }
    }
    h.input_mut().time = None;
    for _ in 0..3 {
        step(&mut h);
    }
    assert!(egui::Popup::is_any_open(&h.ctx));
    assert_eq!(kick(&h).mixer.volume_db, db);
}

/// Keyboard activation keeps the value editor available independently of a pointer hold.
fn open_volume_with_keyboard(h: &mut Harness<'_, SoundApp>) {
    h.get_by_label("Kick volume -3.0").focus();
    for _ in 0..3 {
        step(h);
    }
    h.state_mut().synthetic.extend([
        Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE },
        Event::Key { key: egui::Key::Enter, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE },
    ]);
    for _ in 0..6 {
        step(h);
    }
    assert!(egui::Popup::is_any_open(&h.ctx));
}

#[test]
fn the_popup_fader_writes_touch_automation() {
    let (mut h, id, row) = harness("Kick", "medium", "view.edit_io");
    h.state_mut().run("mix.automation_mode", json!({"track": id.0, "mode": "touch"})).unwrap();
    h.state_mut().engine.transport.playing = true;
    let from = vol_at(row);
    drag(&mut h, from, from - vec2(0.0, 60.0), |h| {
        h.state_mut().engine.transport.position += 4800;
    });
    h.state_mut().engine.transport.playing = false;
    step(&mut h);
    let points = kick(&h).lane(&AutoParam::Volume).map_or(0, |lane| lane.points.len());
    assert!(points > 0, "dragging the readout in Touch mode wrote no automation");
}

#[test]
fn clicking_the_pan_readout_opens_one_slider_on_mono_and_two_on_stereo() {
    for (name, panners) in [("Kick", 1), ("Pad", 2)] {
        let (mut h, _, row) = harness(name, "medium", "view.edit_io");
        let before = undo_steps(&h);
        click(&mut h, pan_at(row));
        assert!(egui::Popup::is_any_open(&h.ctx), "{name}: the click didn't open the sliders");
        let sliders: Vec<_> = h.query_all_by_role(egui::accesskit::Role::Slider).collect();
        assert_eq!(sliders.len(), panners, "{name}: wrong number of pan sliders");
        assert_eq!(undo_steps(&h), before, "{name}: opening the sliders changed the session");

        // Drag the last panner's slider (R on stereo) by 30 points: a slider follows the pointer.
        let slider = sliders.last().unwrap().rect();
        let (from, to) = (slider.center(), slider.center() + vec2(30.0, 0.0));
        let index = panners - 1;
        let pan = track(&h, name).mixer.pan.clone();
        drag(&mut h, from, to, |_| {});
        let moved = track(&h, name).mixer.pan;
        assert_eq!(moved.len(), panners);
        assert!(moved[index] != pan[index], "{name}: the slider didn't move the panner: {pan:?} -> {moved:?}");
        assert_eq!(moved[..index], pan[..index], "{name}: moving R touched L");
        assert_eq!(undo_steps(&h), before + 1, "{name}: a slider drag is one undo step");
    }
}

#[test]
fn a_value_typed_in_the_fader_popup_sets_the_volume() {
    let (mut h, _, _) = harness("Kick", "medium", "view.edit_io");
    open_volume_with_keyboard(&mut h);
    let popup = popup_rect(&h);
    click(&mut h, pos2(popup.center().x, popup.min.y + 14.0));
    let key = |key, modifiers| {
        [
            Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers },
            Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers },
        ]
    };
    h.state_mut().synthetic.extend(key(egui::Key::A, CMD));
    h.state_mut().synthetic.push(Event::Text("-12".into()));
    h.state_mut().synthetic.extend(key(egui::Key::Enter, Modifiers::NONE));
    for _ in 0..10 {
        step(&mut h);
    }
    assert_eq!(kick(&h).mixer.volume_db, -12.0);
}

/// A value typed against the play level does not land on the record level: arming the track
/// while the popup's readout is being edited ends the draft, and Enter then changes neither level.
#[test]
fn arming_the_track_ends_a_value_typed_in_the_fader_popup() {
    let (mut h, id, _) = harness("Kick", "medium", "view.edit_io");
    let record_db = |h: &Harness<'_, SoundApp>| {
        let s = h.state().engine.session();
        soundcraft_engine::record_level::record_volume_db(s, s.track(id).unwrap())
    };
    let (play, record) = (kick(&h).mixer.volume_db, record_db(&h));
    open_volume_with_keyboard(&mut h);
    let popup = popup_rect(&h);
    click(&mut h, pos2(popup.center().x, popup.min.y + 14.0));
    let key = |key, modifiers| {
        [
            Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers },
            Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers },
        ]
    };
    h.state_mut().synthetic.extend(key(egui::Key::A, CMD));
    h.state_mut().synthetic.push(Event::Text("-20".into()));
    for _ in 0..4 {
        step(&mut h);
    }
    h.state_mut().run("mix.record_arm", json!({"track": id.0, "value": true})).unwrap();
    for _ in 0..4 {
        step(&mut h);
    }
    h.state_mut().synthetic.extend(key(egui::Key::Enter, Modifiers::NONE));
    for _ in 0..10 {
        step(&mut h);
    }
    assert_eq!(record_db(&h), record, "the record level did not take the draft");
    assert_eq!(kick(&h).mixer.volume_db, play, "nor did the play level");
}

#[test]
fn opening_the_pan_popup_leaves_a_pan_off_the_percent_grid_alone() {
    let (mut h, id, row) = harness("Kick", "medium", "view.edit_io");
    h.state_mut().run("mix.pan", json!({"track": id.0, "pan": 0.3337})).unwrap();
    let before = undo_steps(&h);
    click(&mut h, pan_at(row));
    assert!(egui::Popup::is_any_open(&h.ctx));
    assert_eq!(kick(&h).mixer.pan, [0.3337], "opening the sliders rewrote the pan");
    assert_eq!(undo_steps(&h), before, "opening the sliders left an undo step");
    assert!(h.query_by_role_and_label(egui::accesskit::Role::Slider, "Pan").is_some(), "the lone pan slider has no name");
}

#[test]
fn a_track_on_a_surround_output_keeps_a_text_only_pan() {
    let (mut h, id, row) = harness("Kick", "medium", "view.edit_io");
    h.state_mut().run("setup.main_format", json!({"format": "5.1"})).unwrap();
    h.state_mut().run("mix.pan", json!({"track": id.0, "pan": 0.5})).unwrap();
    for _ in 0..4 {
        step(&mut h);
    }
    let before = undo_steps(&h);
    click(&mut h, pan_at(row));
    assert!(!egui::Popup::is_any_open(&h.ctx), "the Mix window pans this track with a surround panner, not these sliders");
    press(&mut h, pan_at(row), PointerButton::Primary, ALT);
    assert_eq!(kick(&h).mixer.pan, [0.5]);
    assert_eq!(undo_steps(&h), before);
}

/// The Instruments column has a slot on the tracks whose strip has one in the Mix window: a MIDI track picks an
/// instrument of its own there too, and one held by an insert shows as that insert.
#[test]
fn the_instruments_column_has_a_slot_on_every_track_that_can_have_an_instrument() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    for (name, kind) in [("Keys", "instrument"), ("Seq", "midi"), ("Bass", "midi"), ("Vox", "audio")] {
        app.run("track.new", json!({"name": name, "kind": kind})).unwrap();
    }
    let bass = app.engine.session().track_by_name("Bass").unwrap().id;
    let instrument = soundcraft_dsp::plugins().iter().find(|p| p.is_instrument).unwrap();
    // `mix.insert` refuses an instrument now; a session saved before it did can still hold one.
    app.engine.session_mut().track_mut(bass).unwrap().mixer.inserts[0] = Some(soundcraft_model::Insert::new(instrument.id));
    let (h, ..) = header_harness(app, "Keys", "medium", "view.edit_instruments");
    let slots = ["Instrument for Keys", "Instrument for Seq", "Instrument for Bass", "Insert A for Bass", "Instrument for Vox", "Insert A for Vox"];
    // A filled slot's name starts with its plugin's name, so the slots are found by the end of it.
    let shown: Vec<_> = slots.into_iter().filter(|slot| h.query_all_by_label_contains(slot).next().is_some()).collect();
    assert_eq!(shown, ["Instrument for Keys", "Instrument for Seq", "Insert A for Bass"]);
}

/// The Instruments column has the MIDI input of an instrument or MIDI track, the one its Input selector in the I/O column has (#1921).
#[test]
fn a_tracks_midi_input_is_picked_in_the_instruments_column() {
    for kind in ["instrument", "midi"] {
        picks_the_midi_input(kind);
    }
}

fn picks_the_midi_input(kind: &str) {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Pad".into()]));
    for (name, kind) in [("Keys", kind), ("Vox", "audio")] {
        app.run("track.new", json!({"name": name, "kind": kind})).unwrap();
    }
    app.run("view.edit_io", json!({})).unwrap();
    let (mut h, ..) = header_harness(app, "Keys", "medium", "view.edit_instruments");
    let shown = |h: &Harness<'_, SoundApp>, name: &str| h.get_by_role_and_label(Role::ComboBox, name).accesskit_node().value();
    assert_eq!(shown(&h, "MIDI input for Keys").as_deref(), Some("All MIDI"));
    assert!(h.query_by_label("MIDI input for Vox").is_none(), "an audio track has none");

    let selector = h.get_by_label("MIDI input for Keys").rect().center();
    click(&mut h, selector);
    for choice in ["Pad", "10"] {
        let at = h.get_by_label(choice).rect().center();
        click(&mut h, at);
    }
    for name in ["MIDI input for Keys", "Input for Keys"] {
        assert_eq!(shown(&h, name).as_deref(), Some("Pad ch 10"), "{kind}: {name}");
    }
}
