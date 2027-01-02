//! The MIDI Editor's toolbar: every control is whole and clear of the others whatever the editor's
//! size, all are reached and worked by keyboard, and the settings it holds do what they say.
use egui::accesskit::{Role, Toggled};
use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect, pos2, vec2};
use egui_kittest::{
    Harness, Node,
    kittest::{NodeT, Queryable},
};
use serde_json::{Value, json};
use soundcraft_model::ClipId;
use soundcraft_ui_egui::{Services, SoundApp};

/// The editor on its own, `width` by `height`, on track A's clip; track B has one too. The clips
/// are a whole note times four long.
fn harness(width: f32, height: f32, view: &str) -> (Harness<'static, SoundApp>, [ClipId; 2]) {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let clips = ["A", "B"].map(|name| {
        app.run("track.new", json!({"name": name, "kind": "midi"})).unwrap();
        ClipId(app.run("midi.new_clip", json!({"track": name, "start": 0, "end": 384_000})).unwrap()["clip"].as_u64().unwrap())
    });
    app.run("edit.select", json!({"tracks": ["A"], "start": 0})).unwrap();
    app.run("midi.editor_view", json!({"view": view})).unwrap();
    let editor = Rect::from_min_size(Pos2::ZERO, vec2(width, height));
    let setup = |ctx: &egui::Context| {
        soundcraft_ui_egui::framework::install_headless(ctx);
        soundcraft_ui_egui::fonts::install(ctx, false);
    };
    let mut h = Harness::builder().with_context_setup(setup).with_size(editor.size()).build_ui_state(
        move |ui, app: &mut SoundApp| {
            ui.scope_builder(egui::UiBuilder::new().max_rect(editor), |ui| soundcraft_ui_egui::panels::midi_editor::show(app, ui));
        },
        app,
    );
    h.run_steps(4);
    (h, clips)
}

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    for pressed in [true, false] {
        h.event(Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE });
        h.run_steps(2);
    }
}

/// The start of each control's name in `view`. The piano roll has them all.
fn controls(view: &str) -> Vec<&'static str> {
    let mut names = vec!["Piano roll", "Step Sequencer", "Fretboard", "Follow track selection"];
    if view != "step_grid" {
        names.extend(["Select", "Draw", "Erase", "Actions", "Humanize…", "Grid: ", "Length: ", "Quantize", "Strength", "Swing"]);
    }
    if view == "piano_roll" {
        names.extend(["Select…", "Note color: ", "Scale root", "Scale", "Fit"]);
    }
    names
}

/// The toolbar's control whose name is `name`, or starts with it when it ends in a space.
fn control<'a>(h: &'a Harness<'_, SoundApp>, name: &'a str) -> Node<'a> {
    h.get_by(move |n| {
        !matches!(n.role(), Role::Label | Role::RadioGroup)
            && n.label().is_some_and(|l| if name.ends_with(' ') { l.starts_with(name) } else { l == name })
    })
}

fn setting(h: &mut Harness<'_, SoundApp>, id: &str) -> Value {
    h.state_mut().run(id, json!({})).unwrap()
}

#[test]
fn no_control_is_lost_cut_off_or_covered_at_any_size() {
    for view in ["piano_roll", "step_grid", "fretboard"] {
        for (width, height) in [
            (420.0, 260.0),
            (1500.0, 200.0),
            (700.0, 220.0),
            (420.0, 320.0),
            (420.0, 700.0),
            (560.0, 320.0),
            (700.0, 320.0),
            (900.0, 320.0),
            (1500.0, 320.0),
        ] {
            let (h, _) = harness(width, height, view);
            let editor = Rect::from_min_size(Pos2::ZERO, vec2(width, height));
            let rects: Vec<(&str, Rect)> = controls(view).into_iter().map(|name| (name, control(&h, name).rect())).collect();
            for (i, (name, r)) in rects.iter().enumerate() {
                assert!(editor.contains_rect(*r), "{view} {width}x{height}: {name} is cut off: {r:?}");
                assert!(r.width() >= 24.0 && r.height() >= 24.0, "{view} {width}x{height}: {name} is too small a target: {r:?}");
                for (other, o) in &rects[i + 1..] {
                    assert!(!r.shrink(0.5).intersects(o.shrink(0.5)), "{view} {width}x{height}: {name} {r:?} overlaps {other} {o:?}");
                }
            }
        }
    }
}

#[test]
fn a_cramped_editor_gets_lower_rows_than_a_roomy_one() {
    let bottom = |height| control(&harness(1500.0, height, "piano_roll").0, "Quantize").rect().bottom();
    assert!(bottom(200.0) < bottom(320.0));
}

/// The room the editor gets on a 1366x768 laptop at 150%. Labels beside the values would take a further row there.
const SMALL_SCREEN: egui::Vec2 = vec2(493.0, 260.0);

/// Where there is still too little height the labels go, and with them a row. The tooltips say what the values are.
#[test]
fn a_small_screen_trades_the_labels_for_room_and_names_them_in_tooltips() {
    let bottom = |h: &Harness<'_, SoundApp>| controls("piano_roll").into_iter().map(|name| control(h, name).rect().bottom()).fold(0.0, f32::max);
    let (mut small, _) = harness(SMALL_SCREEN.x, SMALL_SCREEN.y, "piano_roll");
    let (roomy, _) = harness(SMALL_SCREEN.x, 2.0 * SMALL_SCREEN.y, "piano_roll");
    assert!(bottom(&small) < bottom(&roomy));
    for name in ["Note color: ", "Grid: ", "Length: ", "Strength", "Swing"] {
        let at = control(&small, name).rect().center();
        small.hover_at(at);
        small.run_steps(60);
        let said = small.query_all_by_role(Role::Tooltip).any(|tip| tip.query_all_by_label_contains(name).count() > 0);
        assert!(said, "the tooltip names {name}");
    }
}

/// A long value (a dotted or triplet note) widens its menu instead of running past its edge.
#[test]
fn a_menu_grows_to_hold_a_longer_value() {
    let (mut h, _) = harness(1500.0, 320.0, "piano_roll");
    let short = control(&h, "Length: ").rect().width();
    h.state_mut().run("midi.note_length", json!({"length": "1/16t"})).unwrap();
    h.run_steps(2);
    assert!(control(&h, "Length: ").rect().width() > short);
}

#[test]
fn tab_reaches_every_control_and_leaves_the_toolbar() {
    for view in ["piano_roll", "step_grid", "fretboard"] {
        let (mut h, _) = harness(1500.0, 320.0, view);
        control(&h, "Piano roll").focus();
        h.run_steps(2);
        let mut left = controls(view);
        for _ in 0..controls(view).len() {
            left.retain(|name| !control(&h, name).accesskit_node().is_focused());
            press(&mut h, Key::Tab);
        }
        assert!(left.is_empty(), "{view}: Tab passes over {left:?}");
        assert!(!controls(view).into_iter().any(|name| control(&h, name).accesskit_node().is_focused()), "{view}: Tab goes on past the toolbar");
    }
}

/// Open the menu whose name starts with `menu` and pick `item` with the keyboard alone.
fn choose(h: &mut Harness<'_, SoundApp>, menu: &str, item: &str) {
    control(h, menu).focus();
    h.run_steps(2);
    press(h, Key::Enter);
    for _ in 0..12 {
        if h.get_by_label(item).accesskit_node().is_focused() {
            break;
        }
        press(h, Key::ArrowDown);
    }
    assert!(h.get_by_label(item).accesskit_node().is_focused(), "the arrows reach {item} in {menu}");
    press(h, Key::Space);
}

#[test]
fn each_menu_opens_on_its_value_and_gives_the_focus_back() {
    let (mut h, _) = harness(1500.0, 320.0, "piano_roll");
    for (menu, item, now) in
        [("Note color: ", "Channel", "Note color: Channel"), ("Length: ", "1/2 note", "Length: 1/2"), ("Grid: ", "1/32 note", "Grid: 1/32")]
    {
        choose(&mut h, menu, item);
        assert!(h.query_by_label(item).is_none(), "{menu}: a choice closes the menu");
        assert!(control(&h, now).accesskit_node().is_focused(), "the button, now {now}, has the focus");
        press(&mut h, Key::Enter);
        let row = h.get_by_label(item);
        assert!(row.accesskit_node().is_focused() && row.accesskit_node().toggled() == Some(Toggled::True), "{now}: opens on the current value");
        press(&mut h, Key::Escape);
        assert!(h.query_by_label(item).is_none(), "{menu}: Escape closes it");
        assert!(control(&h, now).accesskit_node().is_focused(), "{menu}: and gives the focus back");
    }
    assert_eq!(setting(&mut h, "midi.note_color")["by"], "channel");
    assert_eq!(setting(&mut h, "midi.note_length")["length"], "1/2");
}

/// The button would take Space, and with it Play, as well as Undo.
#[test]
fn a_choice_with_the_mouse_leaves_the_keyboard_to_the_session() {
    let (mut h, _) = harness(1500.0, 320.0, "piano_roll");
    for (menu, item) in [("Note color: ", "Channel"), ("Length: ", "1/2 note"), ("Grid: ", "1/32 note"), ("Actions", "Legato")] {
        control(&h, menu).click();
        h.run_steps(3);
        h.get_by_label(item).click();
        h.run_steps(3);
        assert!(h.query_by_label(item).is_none(), "{menu}: a choice closes the menu");
        assert!(h.ctx.memory(|m| m.focused()).is_none(), "{menu}: nothing keeps the keyboard");
        press(&mut h, Key::Space);
        assert!(h.query_by_label(item).is_none(), "{menu}: Space leaves it closed");
    }
    assert_eq!(setting(&mut h, "midi.note_length")["length"], "1/2");
}

#[test]
fn strength_and_swing_step_with_the_arrow_keys() {
    let (mut h, _) = harness(1500.0, 320.0, "piano_roll");
    for (name, key, back, id) in [("Strength", Key::ArrowDown, Key::ArrowUp, "strength"), ("Swing", Key::ArrowUp, Key::ArrowDown, "swing")] {
        control(&h, name).focus();
        h.run_steps(2);
        let at = |h: &mut Harness<'_, SoundApp>, key| {
            press(h, key);
            setting(h, "midi.quantize_settings")[id].as_i64().unwrap()
        };
        let one = at(&mut h, key);
        let two = at(&mut h, key);
        assert_ne!(one, two, "{name}");
        assert_eq!(at(&mut h, back), one, "{name} steps back as far");
    }
}

/// A typed percentage counts when Quantize is clicked straight after, without Enter.
#[test]
fn quantize_uses_a_strength_just_typed() {
    let (mut h, [clip, _]) = harness(1500.0, 320.0, "piano_roll");
    h.state_mut().run("view.grid", json!({"value": "1/4"})).unwrap();
    h.state_mut().run("midi.note_add", json!({"clip": clip.0, "pitch": 60, "start_ticks": 200, "length_ticks": 100})).unwrap();
    h.run_steps(2);
    let field = control(&h, "Strength").rect().center();
    click(&mut h, field);
    h.run_steps(2);
    h.event(Event::Key { key: Key::A, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND });
    h.event(Event::Text("50".into()));
    h.run_steps(2);
    let quantize = control(&h, "Quantize").rect().center();
    click(&mut h, quantize);
    h.run_steps(3);
    assert_eq!(setting(&mut h, "midi.quantize_settings")["strength"], 50);
    let start = h.state_mut().run("midi.notes", json!({"clip": clip.0})).unwrap()["notes"][0]["start"].as_i64().unwrap();
    assert_eq!(start, 100, "half the way to the grid, once");
}

/// A drag of a percentage is one command, not one for every frame.
#[test]
fn dragging_a_percentage_sets_it_once_at_the_end() {
    let (mut h, _) = harness(1500.0, 320.0, "piano_roll");
    let at = control(&h, "Strength").rect().center();
    let strength = |h: &mut Harness<'_, SoundApp>| setting(h, "midi.quantize_settings")["strength"].as_i64().unwrap();
    let press = |pressed, pos| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.event(Event::PointerMoved(at));
    h.run_steps(1);
    h.event(press(true, at));
    for step in 1..=10 {
        h.event(Event::PointerMoved(at - vec2(4.0 * step as f32, 0.0)));
        h.run_steps(1);
        assert_eq!(strength(&mut h), 100, "not before the drag ends");
    }
    h.event(press(false, at - vec2(40.0, 0.0)));
    h.run_steps(2);
    assert!(strength(&mut h) < 100);
}

#[test]
fn the_grid_menu_can_be_worked_when_the_grid_is_no_note() {
    let (mut h, _) = harness(1500.0, 320.0, "piano_roll");
    h.state_mut().run("view.grid", json!({"value": {"samples": 1000}})).unwrap();
    h.run_steps(2);
    choose(&mut h, "Grid: ", "1/8 note");
    control(&h, "Grid: 1/8");
}

fn click(h: &mut Harness<'_, SoundApp>, at: Pos2) {
    h.event(Event::PointerMoved(at));
    h.run_steps(1);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
}

/// Click in the roll at `x`; returns the start and length of the last note there then is.
fn draw_at(h: &mut Harness<'_, SoundApp>, clip: ClipId, x: f32) -> (i64, i64) {
    click(h, pos2(x, 150.0));
    let notes = h.state_mut().run("midi.notes", json!({"clip": clip.0})).unwrap()["notes"].clone();
    notes.as_array().unwrap().iter().map(|n| (n["start"].as_i64().unwrap(), n["length"].as_i64().unwrap())).max().unwrap()
}

#[test]
fn a_drawn_note_has_the_length_set() {
    let (mut h, [clip, _]) = harness(1500.0, 320.0, "piano_roll");
    h.state_mut().run("midi.editor_tool", json!({"tool": "draw"})).unwrap();
    h.state_mut().run("view.grid", json!({"value": "1/16"})).unwrap();
    let (first, grid) = draw_at(&mut h, clip, 200.0);
    h.state_mut().run("midi.note_length", json!({"length": "1/4"})).unwrap();
    let (second, fixed) = draw_at(&mut h, clip, 903.0);
    assert!(second > first);
    assert_eq!(fixed, 4 * grid, "a quarter note on a sixteenth grid");
    assert_eq!(second % grid, 0, "and it still starts on the grid");
}

#[test]
fn follow_track_selection_off_keeps_the_clip_shown() {
    let (mut h, [a, b]) = harness(1500.0, 320.0, "piano_roll");
    let shown = |h: &Harness<'_, SoundApp>| soundcraft_ui_egui::panels::midi_editor::target_clip(h.state());
    let on = |h: &Harness<'_, SoundApp>| control(h, "Follow track selection").accesskit_node().toggled();
    assert_eq!((on(&h), shown(&h)), (Some(Toggled::True), Some(a)));
    control(&h, "Follow track selection").focus();
    h.run_steps(2);
    press(&mut h, Key::Space);
    assert_eq!(on(&h), Some(Toggled::False));
    h.state_mut().run("edit.select", json!({"tracks": ["B"], "start": 0})).unwrap();
    h.run_steps(2);
    assert_eq!(shown(&h), Some(a), "another track selected");
    press(&mut h, Key::Space);
    assert_eq!((on(&h), shown(&h)), (Some(Toggled::True), Some(b)));
}

/// The MIDI Keyboard has no such switch: what is played on it goes to the track that is selected.
#[test]
fn the_midi_keyboard_follows_the_track_selection_while_the_editor_does_not() {
    let (h, [a, b]) = harness(1500.0, 320.0, "piano_roll");
    let mut app = h.into_state();
    app.run("midi.follow_track", json!({"on": false})).unwrap();
    app.run("edit.select", json!({"tracks": ["B"], "start": 0})).unwrap();
    assert_eq!(soundcraft_ui_egui::panels::midi_editor::target_clip(&app), Some(a));
    app.ui.show_midi_keyboard = true;
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1000.0, 600.0))
        .build_ui_state(|ui, app: &mut SoundApp| soundcraft_ui_egui::panels::windows::show(app, ui.ctx()), app);
    h.run_steps(3);
    // The keys are drawn just above this text.
    let text = h.get_by_label_contains("Click and hold keys to play").rect();
    let key = pos2(text.min.x + 8.0, text.min.y - 16.0);
    h.hover_at(key);
    h.run_steps(1);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: key, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
    let notes = [a, b].map(|id| match &h.state().engine.session().find_clip(id).unwrap().1.content {
        soundcraft_model::ClipContent::Midi { sequence } => sequence.notes.len(),
        _ => panic!("not MIDI"),
    });
    assert_eq!(notes, [0, 1]);
}

/// Where `text` is painted, as the rect of its galley.
fn painted(h: &Harness<'_, SoundApp>, text: &str) -> Vec<Rect> {
    h.output()
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::Shape::Text(t) if t.galley.text() == text => Some(t.galley.rect.translate(t.pos.to_vec2())),
            _ => None,
        })
        .collect()
}

#[test]
fn in_a_narrow_editor_the_toolbar_clears_the_title_and_tab_scrolls_to_the_last_button() {
    let (mut h, _) = crate::midi_note_ops::editor(&[(60, 0, 480)]);
    let window = vec2(1000.0, 700.0);
    h.set_size(window);
    h.run_steps(6);
    let first = h.get_by_role_and_label(Role::Button, "Actions").rect();
    // The header's title: where the toolbar shares its row, it clears the title.
    for title in painted(&h, "MIDI EDITOR") {
        assert!(!title.y_range().intersects(first.y_range()) || first.min.x >= title.max.x, "the first button {first:?} covers the title {title:?}");
    }

    h.get_by_role_and_label(Role::Button, "Actions").focus();
    h.run_steps(2);
    for _ in 0..30 {
        if h.query_by_role_and_label(Role::Button, "Fit").is_some_and(|n| n.is_focused()) {
            break;
        }
        h.key_press(Key::Tab);
        h.run_steps(2);
    }
    h.run_steps(4);
    let last = h.get_by_role_and_label(Role::Button, "Fit");
    assert!(last.is_focused(), "Tab reaches the last button");
    let seen = Rect::from_min_size(Pos2::ZERO, window);
    assert!(seen.contains_rect(last.rect()), "the last button {:?} is out of view in {seen:?}", last.rect());
}

/// Where the whole hint doesn't fit, the editor drops what the tool does rather than cutting it off in mid-word, and the
/// hint still reads whole to a screen reader.
#[test]
fn in_a_narrow_editor_the_hint_ends_in_an_ellipsis_before_the_toolbar_and_reads_whole() {
    let (mut h, _) = crate::midi_note_ops::editor(&[(60, 0, 480)]);
    h.set_size(vec2(700.0, 700.0));
    h.run_steps(6);
    let first = h.get_by_role_and_label(Role::Button, "Actions").rect();
    let shown = h
        .output()
        .shapes
        .iter()
        .find_map(|c| match &c.shape {
            egui::Shape::Text(t) if t.galley.text().starts_with("1 notes") => Some((t.galley.rect.translate(t.pos.to_vec2()), t.galley.text())),
            _ => None,
        })
        .expect("the hint is drawn");
    assert!(shown.0.max.x <= 700.0, "the hint {:?} runs past the editor", shown.0);
    assert!(!shown.1.contains("Delete: remove"), "the hint isn't shortened: {}", shown.1);
    // Where the toolbar shares the hint's row, the hint stops short of it.
    assert!(
        !shown.0.y_range().intersects(first.y_range()) || shown.0.max.x <= first.min.x,
        "the hint {:?} runs under the first button {first:?}",
        shown.0
    );
    let whole = |l: &str| l.starts_with("1 notes") && l.contains("Delete: remove") && l.ends_with("Alt+wheel: row height");
    // A label's text is its accessible value, as for `ui.label`.
    assert!(h.query_by(|n| n.role() == Role::Label && n.value().is_some_and(|v| whole(&v))).is_some(), "the whole hint isn't readable");
}
