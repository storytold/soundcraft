//! The MIDI Editor's tool palette: Select, Draw and Erase as radio buttons after the view switch.
//! Draw adds notes whatever the Edit window's tool is; Erase deletes a clicked note, and a drag
//! deletes every note it crosses as one undo step.
use egui::accesskit::{Role, Toggled};
use egui::{CursorIcon, Event, Id, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_model::{ClipContent, ClipId};
use soundcraft_ui_egui::{Services, SoundApp};

fn harness() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.show_midi_editor = true;
    app.run("edit.select", json!({"tracks": ["Keys"]})).unwrap();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.event(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(1);
    h.event(Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

fn tool(app: &mut SoundApp) -> String {
    app.run("midi.editor_tool", json!({})).unwrap()["tool"].as_str().unwrap().to_string()
}

#[test]
fn the_palette_names_each_tool_and_the_keyboard_picks_one() {
    let mut h = harness();
    assert_eq!(h.get_by_role_and_label(Role::RadioButton, "Select").accesskit_node().toggled(), Some(Toggled::True));
    for name in ["Draw", "Erase"] {
        let node = h.get_by_role_and_label(Role::RadioButton, name);
        assert_eq!(node.accesskit_node().toggled(), Some(Toggled::False), "{name}");
        assert!(!node.accesskit_node().is_disabled(), "{name} works");
    }
    h.get_by_role_and_label(Role::RadioButton, "Select").focus();
    h.run_steps(2);
    press(&mut h, Key::ArrowRight);
    assert!(h.get_by_role_and_label(Role::RadioButton, "Draw").accesskit_node().is_focused(), "Right moves to the next tool");
    press(&mut h, Key::Space);
    assert_eq!(tool(h.state_mut()), "draw");
    assert_eq!(h.get_by_role_and_label(Role::RadioButton, "Draw").accesskit_node().toggled(), Some(Toggled::True));
    assert_eq!(h.get_by_role_and_label(Role::RadioButton, "Select").accesskit_node().toggled(), Some(Toggled::False));
}

fn frame(ctx: &egui::Context, app: &mut SoundApp, events: Vec<Event>) -> CursorIcon {
    let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))), events, ..Default::default() };
    let mut out = ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    out.platform_output.cursor_icon
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Default::default() }
}

fn click(ctx: &egui::Context, app: &mut SoundApp, at: Pos2) {
    frame(ctx, app, vec![Event::PointerMoved(at)]);
    frame(ctx, app, vec![button(at, true)]);
    frame(ctx, app, vec![button(at, false)]);
}

fn notes(app: &SoundApp, clip: u64) -> usize {
    match app.engine.session().find_clip(ClipId(clip)).map(|(_, c)| &c.content) {
        Some(ClipContent::Midi { sequence }) => sequence.notes.len(),
        _ => panic!("MIDI clip required"),
    }
}

#[test]
fn draw_adds_notes_and_erase_removes_them_by_click_and_by_drag() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.show_midi_editor = true;
    let clip = app.run("midi.new_clip", json!({"track": "Keys", "start": 0, "length": 96000})).unwrap()["clip"].as_u64().unwrap();
    app.run("edit.select", json!({"clips": [clip]})).unwrap();
    // Not the Edit window's Pencil: the editor's own Draw tool adds the notes.
    app.run("edit.tool", json!({"tool": "grabber"})).unwrap();
    app.run("midi.editor_tool", json!({"tool": "draw"})).unwrap();
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    for _ in 0..6 {
        frame(&ctx, &mut app, vec![]);
    }
    let body = ctx.data(|d| d.get_temp::<Rect>(Id::unique("soundcraft-midi-body"))).unwrap();
    let (a, m, b) =
        (pos2(body.left() + 200.0, body.top() + 130.0), pos2(body.left() + 300.0, body.top() + 130.0), pos2(body.left() + 400.0, body.top() + 130.0));
    for at in [a, m, b] {
        click(&ctx, &mut app, at);
    }
    assert_eq!(notes(&app, clip), 3, "Draw adds a note per click");

    app.run("midi.editor_tool", json!({"tool": "erase"})).unwrap();
    click(&ctx, &mut app, a);
    assert_eq!(notes(&app, clip), 2, "a click with Erase deletes the note under it");
    app.run("edit.undo", json!({})).unwrap();
    assert_eq!(notes(&app, clip), 3);

    let escape = |pressed| Event::Key { key: Key::Escape, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    frame(&ctx, &mut app, vec![Event::PointerMoved(a)]);
    frame(&ctx, &mut app, vec![button(a, true)]);
    for step in 1..=10 {
        frame(&ctx, &mut app, vec![Event::PointerMoved(a + (b - a) * (step as f32 / 10.0))]);
    }
    frame(&ctx, &mut app, vec![escape(true)]);
    frame(&ctx, &mut app, vec![escape(false)]);
    frame(&ctx, &mut app, vec![button(b, false)]);
    assert_eq!(notes(&app, clip), 3, "Escape drops an Erase drag without deleting");

    // A fast drag: one frame jumps from near the first note to the last, over the middle one.
    frame(&ctx, &mut app, vec![Event::PointerMoved(a)]);
    frame(&ctx, &mut app, vec![button(a, true)]);
    frame(&ctx, &mut app, vec![Event::PointerMoved(a + vec2(12.0, 0.0))]);
    frame(&ctx, &mut app, vec![Event::PointerMoved(b)]);
    frame(&ctx, &mut app, vec![button(b, false)]);
    assert_eq!(notes(&app, clip), 0, "a drag with Erase deletes every note it crosses, also between frames");
    app.run("edit.undo", json!({})).unwrap();
    assert_eq!(notes(&app, clip), 3, "and one undo brings them all back");

    // The last stretch and the release in one frame: the notes on that stretch go too.
    frame(&ctx, &mut app, vec![Event::PointerMoved(a)]);
    frame(&ctx, &mut app, vec![button(a, true)]);
    frame(&ctx, &mut app, vec![Event::PointerMoved(a + vec2(12.0, 0.0))]);
    frame(&ctx, &mut app, vec![Event::PointerMoved(b), button(b, false)]);
    assert_eq!(notes(&app, clip), 0, "the stretch moved on the release frame is erased too");
    app.run("edit.undo", json!({})).unwrap();

    // A second note in the very same place as the middle one: a drag across takes both.
    let first = app.run("midi.notes", json!({"clip": clip})).unwrap()["notes"][1].clone();
    app.run("midi.note_add", json!({"clip": clip, "pitch": first["pitch"], "start_ticks": first["start"], "length_ticks": first["length"]})).unwrap();
    assert_eq!(notes(&app, clip), 4);
    frame(&ctx, &mut app, vec![Event::PointerMoved(a)]);
    frame(&ctx, &mut app, vec![button(a, true)]);
    for step in 1..=10 {
        frame(&ctx, &mut app, vec![Event::PointerMoved(a + (b - a) * (step as f32 / 10.0))]);
    }
    frame(&ctx, &mut app, vec![button(b, false)]);
    assert_eq!(notes(&app, clip), 0, "notes stacked in one place are all erased");
    app.run("edit.undo", json!({})).unwrap();
    app.run("edit.undo", json!({})).unwrap();
    assert_eq!(notes(&app, clip), 3);
}

/// A command that changes the notes ends an Erase drag, also when the values at the crossed indices
/// still match: a crossed note deleted and an identical one added in its place before the next
/// frame, or a note added further on (#2919).
#[test]
fn an_erase_drag_ends_when_a_command_replaces_or_adds_a_note() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.show_midi_editor = true;
    let clip = app.run("midi.new_clip", json!({"track": "Keys", "start": 0, "length": 96000})).unwrap()["clip"].as_u64().unwrap();
    app.run("edit.select", json!({"clips": [clip]})).unwrap();
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    for _ in 0..6 {
        frame(&ctx, &mut app, vec![]);
    }
    let body = ctx.data(|d| d.get_temp::<Rect>(Id::unique("soundcraft-midi-body"))).unwrap();
    let at = |x: f32| pos2(body.left() + x, body.top() + 130.0);
    app.run("midi.editor_tool", json!({"tool": "draw"})).unwrap();
    for x in [200.0, 300.0, 400.0] {
        click(&ctx, &mut app, at(x));
    }
    assert_eq!(notes(&app, clip), 3);
    app.run("midi.editor_tool", json!({"tool": "erase"})).unwrap();
    // Across the middle note only.
    frame(&ctx, &mut app, vec![Event::PointerMoved(at(270.0))]);
    frame(&ctx, &mut app, vec![button(at(270.0), true)]);
    for x in [290.0, 310.0, 330.0] {
        frame(&ctx, &mut app, vec![Event::PointerMoved(at(x))]);
    }
    assert!(app.midi.erasing.as_ref().is_some_and(|d| d.notes.iter().map(|(i, _)| *i).eq([1])), "the drag crossed the middle note");
    // Another client replaces the middle note with an identical one before the editor draws again.
    let middle = app.run("midi.notes", json!({"clip": clip})).unwrap()["notes"][1].clone();
    app.run("midi.note_delete", json!({"clip": clip, "indices": [1]})).unwrap();
    let add = json!({"clip": clip, "pitch": middle["pitch"], "velocity": middle["velocity"], "channel": middle["channel"], "start_ticks": middle["start"], "length_ticks": middle["length"]});
    assert_eq!(app.run("midi.note_add", add).unwrap()["index"], 1, "the replacement sits where the crossed note was");
    frame(&ctx, &mut app, vec![Event::PointerMoved(at(330.0))]);
    frame(&ctx, &mut app, vec![button(at(330.0), false)]);
    assert_eq!(notes(&app, clip), 3, "the replacement is not erased");
    assert!(app.ui.status.contains("nothing was erased"), "and the status line says why: {}", app.ui.status);

    // A note added ahead of the drag, past every note it crossed: those keep their places, but
    // the rest of the drag must not take the new note.
    app.ui.status.clear();
    frame(&ctx, &mut app, vec![Event::PointerMoved(at(270.0))]);
    frame(&ctx, &mut app, vec![button(at(270.0), true)]);
    for x in [290.0, 310.0, 330.0] {
        frame(&ctx, &mut app, vec![Event::PointerMoved(at(x))]);
    }
    assert!(app.midi.erasing.as_ref().is_some_and(|d| d.notes.iter().map(|(i, _)| *i).eq([1])), "the drag crossed the middle note");
    let all = app.run("midi.notes", json!({"clip": clip})).unwrap()["notes"].clone();
    let start = |i: usize| all[i]["start"].as_i64().unwrap();
    let ahead = json!({"clip": clip, "pitch": all[2]["pitch"], "start_ticks": 2 * start(2) - start(1), "length_ticks": all[2]["length"]});
    assert_eq!(app.run("midi.note_add", ahead).unwrap()["index"], 3, "the new note is the last");
    frame(&ctx, &mut app, vec![Event::PointerMoved(at(530.0))]);
    frame(&ctx, &mut app, vec![button(at(530.0), false)]);
    assert_eq!(notes(&app, clip), 4, "neither the crossed notes nor the new one are erased");
    assert!(app.ui.status.contains("nothing was erased"), "and the status line says why: {}", app.ui.status);

    // The editor's own edit counts too: an arrow key nudges the selected last note, still ahead of
    // the drag.
    app.ui.status.clear();
    frame(&ctx, &mut app, vec![Event::PointerMoved(at(270.0))]);
    frame(&ctx, &mut app, vec![button(at(270.0), true)]);
    for x in [290.0, 310.0, 330.0] {
        frame(&ctx, &mut app, vec![Event::PointerMoved(at(x))]);
    }
    assert!(app.midi.erasing.as_ref().is_some_and(|d| !d.notes.is_empty()), "the drag crossed a note");
    app.midi.selected = vec![3];
    let last = |app: &mut SoundApp| app.run("midi.notes", json!({"clip": clip})).unwrap()["notes"][3]["start"].as_i64().unwrap();
    let before = last(&mut app);
    let key = |pressed| Event::Key { key: Key::ArrowLeft, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    frame(&ctx, &mut app, vec![key(true), key(false)]);
    assert!(last(&mut app) < before, "the arrow key moved the note");
    frame(&ctx, &mut app, vec![Event::PointerMoved(at(530.0))]);
    frame(&ctx, &mut app, vec![button(at(530.0), false)]);
    assert_eq!(notes(&app, clip), 4, "nothing is erased after the nudge");
    assert!(app.ui.status.contains("nothing was erased"), "and the status line says why: {}", app.ui.status);

    // Undo (here of the nudge) ends the drag with the same notice.
    app.ui.status.clear();
    frame(&ctx, &mut app, vec![Event::PointerMoved(at(270.0))]);
    frame(&ctx, &mut app, vec![button(at(270.0), true)]);
    for x in [290.0, 310.0, 330.0] {
        frame(&ctx, &mut app, vec![Event::PointerMoved(at(x))]);
    }
    assert!(app.midi.erasing.as_ref().is_some_and(|d| !d.notes.is_empty()), "the drag crossed a note");
    app.run("edit.undo", json!({})).unwrap();
    frame(&ctx, &mut app, vec![button(at(330.0), false)]);
    assert_eq!(notes(&app, clip), 4, "nothing is erased after the Undo");
    assert!(app.ui.status.contains("nothing was erased"), "and the status line says why: {}", app.ui.status);
}

#[test]
fn an_erase_drag_is_dropped_when_the_clip_changes_under_it() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.show_midi_editor = true;
    let clip = app.run("midi.new_clip", json!({"track": "Keys", "start": 0, "length": 96000})).unwrap()["clip"].as_u64().unwrap();
    app.run("edit.select", json!({"clips": [clip]})).unwrap();
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    for _ in 0..6 {
        frame(&ctx, &mut app, vec![]);
    }
    let body = ctx.data(|d| d.get_temp::<Rect>(Id::unique("soundcraft-midi-body"))).unwrap();
    let at = |x: f32| pos2(body.left() + x, body.top() + 130.0);
    app.run("midi.editor_tool", json!({"tool": "draw"})).unwrap();
    for x in [200.0, 300.0, 400.0] {
        click(&ctx, &mut app, at(x));
    }
    assert_eq!(notes(&app, clip), 3);
    app.run("midi.editor_tool", json!({"tool": "erase"})).unwrap();
    // Across the middle note only.
    frame(&ctx, &mut app, vec![Event::PointerMoved(at(270.0))]);
    frame(&ctx, &mut app, vec![button(at(270.0), true)]);
    for x in [290.0, 310.0, 330.0] {
        frame(&ctx, &mut app, vec![Event::PointerMoved(at(x))]);
    }
    // Something else deletes the first note meanwhile: the middle one's index now names the last.
    app.run("midi.note_delete", json!({"clip": clip, "indices": [0]})).unwrap();
    frame(&ctx, &mut app, vec![Event::PointerMoved(at(330.0))]);
    frame(&ctx, &mut app, vec![button(at(330.0), false)]);
    let left = app.run("midi.notes", json!({"clip": clip})).unwrap()["notes"].as_array().unwrap().len();
    assert_eq!(left, 2, "nothing the drag did not cross is erased");
    assert!(app.ui.status.contains("nothing was erased"), "and the status line says why: {}", app.ui.status);

    // A drag across a note, the editor hidden before the release, then shown again: nothing is
    // left marked, and nothing is erased.
    frame(&ctx, &mut app, vec![Event::PointerMoved(at(370.0))]);
    frame(&ctx, &mut app, vec![button(at(370.0), true)]);
    for x in [390.0, 410.0, 430.0] {
        frame(&ctx, &mut app, vec![Event::PointerMoved(at(x))]);
    }
    assert!(app.midi.erasing.as_ref().is_some_and(|d| !d.notes.is_empty()), "the drag has marked a note");
    app.run("window.midi_back", json!({})).unwrap();
    frame(&ctx, &mut app, vec![button(at(430.0), false)]);
    frame(&ctx, &mut app, vec![]);
    app.ui.show_midi_editor = true;
    frame(&ctx, &mut app, vec![]);
    assert!(app.midi.erasing.is_none(), "a drag that ended while the editor was hidden is dropped");
    let left = app.run("midi.notes", json!({"clip": clip})).unwrap()["notes"].as_array().unwrap().len();
    assert_eq!(left, 2);

    // The tool changed and changed back before the editor drew again: the drag still belonged to
    // the old Erase, so nothing is erased.
    frame(&ctx, &mut app, vec![Event::PointerMoved(at(370.0))]);
    frame(&ctx, &mut app, vec![button(at(370.0), true)]);
    for x in [390.0, 410.0, 430.0] {
        frame(&ctx, &mut app, vec![Event::PointerMoved(at(x))]);
    }
    assert!(app.midi.erasing.as_ref().is_some_and(|d| !d.notes.is_empty()), "the drag has marked a note");
    app.run("midi.editor_tool", json!({"tool": "select"})).unwrap();
    app.run("midi.editor_tool", json!({"tool": "erase"})).unwrap();
    frame(&ctx, &mut app, vec![button(at(430.0), false)]);
    let left = app.run("midi.notes", json!({"clip": clip})).unwrap()["notes"].as_array().unwrap().len();
    assert_eq!(left, 2, "a drag from before a tool change erases nothing");
}

#[test]
fn in_a_narrow_editor_the_toolbar_stays_clear_of_the_tool_palette() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.show_midi_editor = true;
    app.run("edit.select", json!({"tracks": ["Keys"]})).unwrap();
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(800.0, 900.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        },
        app,
    );
    h.run_steps(4);
    let erase = h.get_by_role_and_label(Role::RadioButton, "Erase").rect();
    let before = h.state().engine.session().clone();
    // A real click on the middle of the Erase tool, through egui's hit testing.
    let at = erase.center();
    h.event(Event::PointerMoved(at));
    h.run_steps(1);
    h.event(button(at, true));
    h.run_steps(1);
    h.event(button(at, false));
    h.run_steps(2);
    assert_eq!(tool(h.state_mut()), "erase", "the click picks the Erase tool");
    let after = h.state().engine.session();
    assert_eq!(serde_json::to_value(&before.tracks).unwrap(), serde_json::to_value(&after.tracks).unwrap(), "and runs no toolbar action on the clip");
}

#[test]
fn at_its_narrowest_the_editor_keeps_every_toolbar_control_whole_and_clickable() {
    // The editor at the narrowest the dock lets it be (420 px wide), drawn on its own.
    const WIDTH: f32 = 420.0;
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let clip = app.run("midi.new_clip", json!({"track": "Keys", "start": 0, "length": 96000})).unwrap()["clip"].as_u64().unwrap();
    // Off the grid, with a gap and a middling velocity, so each toolbar operation changes the notes.
    for (start, length) in [(37, 200), (1000, 100)] {
        app.run("midi.note_add", json!({"clip": clip, "pitch": 60, "start_ticks": start, "length_ticks": length, "velocity": 64})).unwrap();
    }
    app.run("edit.select", json!({"clips": [clip]})).unwrap();
    let setup = |ctx: &egui::Context| {
        soundcraft_ui_egui::framework::install_headless(ctx);
        soundcraft_ui_egui::fonts::install(ctx, false);
    };
    let mut h = Harness::builder().with_context_setup(setup).with_size(vec2(WIDTH, 320.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            let editor = Rect::from_min_size(Pos2::ZERO, vec2(WIDTH, 320.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(editor), |ui| soundcraft_ui_egui::panels::midi_editor::show(app, ui));
        },
        app,
    );
    h.run_steps(4);
    // The velocity steps change the selected notes, so they wait for a selection.
    h.state_mut().midi.selected = vec![0, 1];
    h.run_steps(2);
    let editor = Rect::from_min_size(Pos2::ZERO, vec2(WIDTH, 320.0));
    let palette = h.get_by_role_and_label(Role::RadioButton, "Erase").rect();
    let grid = h
        .query_all_by_role(Role::Button)
        .filter_map(|n| n.accesskit_node().label())
        .find(|l| l.starts_with("Grid: "))
        .expect("the Grid menu is there");
    // Each control, and what a click on it shows: the notes changing, or its menu opening.
    let controls: [(&str, Option<&str>); 3] = [("Actions", Some("Legato")), (grid.as_str(), Some("Triplet")), ("Quantize", None)];
    let real_click = |h: &mut Harness<'_, SoundApp>, at: Pos2| {
        h.event(Event::PointerMoved(at));
        h.run_steps(1);
        h.event(button(at, true));
        h.run_steps(1);
        h.event(button(at, false));
        h.run_steps(2);
    };
    for (name, opens) in controls {
        let r = h.get_by_role_and_label(Role::Button, name).rect();
        assert!(editor.contains_rect(r), "{name} lies inside the editor: {r:?}");
        let beside_palette = r.min.y < palette.max.y;
        assert!(!beside_palette || r.min.x > palette.max.x, "{name} doesn't overlap the tool palette: {r:?}");
        let before = app_notes(h.state(), clip);
        real_click(&mut h, r.center());
        match opens {
            None => assert_ne!(app_notes(h.state(), clip), before, "a click on {name} runs it"),
            Some(item) => {
                assert!(h.query_by_label(item).is_some(), "a click on {name} opens its menu");
                press(&mut h, Key::Escape);
                assert!(h.query_by_label(item).is_none(), "and Escape closes it");
            }
        }
    }
    // Items of the Actions menu run from there too.
    for item in ["Vel −10", "Vel +10", "Legato"] {
        h.state_mut().midi.selected = vec![0, 1];
        h.run_steps(1);
        let actions = h.get_by_role_and_label(Role::Button, "Actions").rect();
        real_click(&mut h, actions.center());
        let r = h.get_by_label(item).rect();
        let before = app_notes(h.state(), clip);
        real_click(&mut h, r.center());
        assert_ne!(app_notes(h.state(), clip), before, "{item} from the Actions menu runs");
    }
}

#[test]
fn with_no_notes_selected_the_velocity_steps_keep_their_whole_labels() {
    let mut h = harness();
    soundcraft_ui_egui::fonts::install(&h.ctx, false);
    // The toolbar is placed with the width it measured the frame before, so give it frames to settle.
    h.run_steps(8);
    assert!(h.state().midi.selected.is_empty(), "no note is selected");
    h.get_by_role_and_label(Role::Button, "Actions").click();
    h.run_steps(3);
    let style = h.ctx.global_style();
    let font = egui::TextStyle::Button.resolve(&style);
    let pad = style.spacing.button_padding.x;
    for name in ["Vel −10", "Vel +10"] {
        let r = h.get_by_role_and_label(Role::Button, name).rect();
        let text = h.ctx.fonts_mut(|f| f.layout_no_wrap(name.to_owned(), font.clone(), egui::Color32::WHITE).size().x);
        assert!(r.width() + 0.5 >= text + 2.0 * pad, "{name} needs its label ({text} pt) and padding ({pad} pt each side), got {}", r.width());
        let painted: Vec<_> = h
            .output()
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == name => Some(t.galley.size().x),
                _ => None,
            })
            .collect();
        assert_eq!(painted, [text], "{name} is painted once at the regular button size");
    }
}

/// Vel −10 and Vel +10 in the Actions menu dim when no notes are selected and return to full ink once notes are selected.
#[test]
fn velocity_steps_in_actions_menu_dim_when_no_notes_are_selected() {
    let mut h = harness();
    soundcraft_ui_egui::fonts::install(&h.ctx, false);
    h.run_steps(8);
    let ink_of = |h: &Harness<'_, SoundApp>, label: &str| {
        h.output()
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    let section = t.galley.job.sections[0].format.color;
                    Some(t.override_text_color.unwrap_or(if section == egui::Color32::PLACEHOLDER { t.fallback_color } else { section }))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing menu item {label}"))
    };
    let alpha_weight = |c: egui::Color32| (u32::from(c.r()) + u32::from(c.g()) + u32::from(c.b())) * u32::from(c.a());

    assert!(h.state().midi.selected.is_empty());
    h.get_by_role_and_label(Role::Button, "Actions").click();
    h.run_steps(3);
    let legato = ink_of(&h, "Legato");
    let disabled_minus = ink_of(&h, "Vel −10");
    let disabled_plus = ink_of(&h, "Vel +10");
    assert!(
        alpha_weight(disabled_minus) < alpha_weight(legato) && alpha_weight(disabled_plus) < alpha_weight(legato),
        "disabled velocity items should be dimmed compared to enabled Legato: -10={disabled_minus:?} +10={disabled_plus:?} Legato={legato:?}"
    );

    h.state_mut().midi.selected = vec![0];
    h.run_steps(3);
    let enabled_minus = ink_of(&h, "Vel −10");
    let enabled_plus = ink_of(&h, "Vel +10");
    assert!(
        alpha_weight(disabled_minus) < alpha_weight(enabled_minus) && alpha_weight(disabled_plus) < alpha_weight(enabled_plus),
        "velocity items should brighten once notes are selected: disabled=({disabled_minus:?}, {disabled_plus:?}) enabled=({enabled_minus:?}, {enabled_plus:?})"
    );
}

fn app_notes(app: &SoundApp, clip: u64) -> serde_json::Value {
    match app.engine.session().find_clip(ClipId(clip)).map(|(_, c)| &c.content) {
        Some(ClipContent::Midi { sequence }) => serde_json::to_value(&sequence.notes).unwrap(),
        _ => panic!("MIDI clip required"),
    }
}

/// #2879: Escape during a move or a trim of a note drops it, as it does an Erase drag: the note stays as it was,
/// also once the button comes up, and Undo has nothing new. Without Escape the same drag edits the note.
#[test]
fn escape_drops_a_note_move_or_trim() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.show_midi_editor = true;
    let clip = app.run("midi.new_clip", json!({"track": "Keys", "start": 0, "length": 96000})).unwrap()["clip"].as_u64().unwrap();
    app.run("edit.select", json!({"clips": [clip]})).unwrap();
    app.run("edit.tool", json!({"tool": "grabber"})).unwrap();
    app.run("midi.editor_tool", json!({"tool": "draw"})).unwrap();
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    for _ in 0..6 {
        frame(&ctx, &mut app, vec![]);
    }
    let body = ctx.data(|d| d.get_temp::<Rect>(Id::unique("soundcraft-midi-body"))).unwrap();
    let at = pos2(body.left() + 300.0, body.top() + 130.0);
    click(&ctx, &mut app, at);
    app.run("midi.editor_tool", json!({"tool": "select"})).unwrap();
    frame(&ctx, &mut app, vec![]);
    // The note's trim zones, by their cursor: its end is the last of them, its middle halfway between the two.
    let zones: Vec<Pos2> = (-200..200)
        .map(|dx| at + vec2(dx as f32, 0.0))
        .filter(|&p| frame(&ctx, &mut app, vec![Event::PointerMoved(p)]) == CursorIcon::ResizeHorizontal)
        .collect();
    let (first, end) = (zones[0], *zones.last().unwrap());
    let note = |app: &SoundApp| match app.engine.session().find_clip(ClipId(clip)).map(|(_, c)| &c.content) {
        Some(ClipContent::Midi { sequence }) => (sequence.notes[0].pitch, sequence.notes[0].start, sequence.notes[0].length),
        _ => panic!("MIDI clip required"),
    };
    for (from, trim) in [(end, true), (first + (end - first) / 2.0, false)] {
        for escape in [true, false] {
            let (before, revision) = (note(&app), app.engine.revision);
            frame(&ctx, &mut app, vec![Event::PointerMoved(from)]);
            frame(&ctx, &mut app, vec![button(from, true)]);
            for step in 1..=10 {
                frame(&ctx, &mut app, vec![Event::PointerMoved(from + vec2(step as f32 * 10.0, 0.0))]);
            }
            assert_eq!(app.midi.drag.as_ref().map(|d| d.trim.is_some()), Some(trim), "the drag under test is held");
            if escape {
                for pressed in [true, false] {
                    frame(
                        &ctx,
                        &mut app,
                        vec![Event::Key { key: Key::Escape, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE }],
                    );
                }
            }
            frame(&ctx, &mut app, vec![Event::PointerMoved(from + vec2(110.0, 0.0))]);
            frame(&ctx, &mut app, vec![button(from + vec2(110.0, 0.0), false)]);
            frame(&ctx, &mut app, vec![]);
            assert_eq!(note(&app) == before, escape, "trim: {trim}, escape: {escape}: {before:?} became {:?}", note(&app));
            assert_eq!(app.engine.revision == revision, escape, "trim: {trim}, escape: {escape}: the document");
        }
    }
}
