//! Switching patterns in the MIDI Editor (#2394): the pattern menu, the song map beside it and the
//! Alt+Up / Alt+Down keys, by keyboard and pointer, in every view.
use egui::accesskit::{Live, Role, Toggled};
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{
    Harness, Node,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_model::ClipId;
use soundcraft_ui_egui::{Services, SoundApp};

/// One 4/4 bar at the default 120 bpm and 48 kHz.
const BAR: i64 = 96_000;
const VIEWS: [&str; 3] = ["piano_roll", "step_grid", "fretboard"];
/// `(first bar counted from 0, bars, name)`.
const SONG: [(i64, i64, &str); 4] = [(0, 8, "Intro"), (8, 16, "Verse"), (24, 1, "Fill"), (25, 24, "Chorus")];

fn harness_sized(width: f32, view: &str, patterns: &[(i64, i64, &str)]) -> (Harness<'static, SoundApp>, Vec<ClipId>) {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"kind": "midi", "name": "Drums"})).unwrap();
    let ids: Vec<ClipId> = patterns
        .iter()
        .map(|(at, bars, name)| {
            let made = app.run("midi.new_clip", json!({"track": "Drums", "start": at * BAR, "length": bars * BAR})).unwrap();
            app.run("clip.rename", json!({"clip": made["clip"], "name": name})).unwrap();
            ClipId(made["clip"].as_u64().unwrap())
        })
        .collect();
    app.run("edit.select", json!({"clips": [ids[0]]})).unwrap();
    app.run("midi.editor_view", json!({"view": view})).unwrap();
    app.ui.show_midi_editor = true;
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(width, 1000.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                // Playback moves by the frames, however fast this machine draws them.
                app.advance_test_clock(std::time::Duration::from_secs(1) / 60);
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(5);
    (h, ids)
}

fn harness(view: &str) -> (Harness<'static, SoundApp>, Vec<ClipId>) {
    harness_sized(1600.0, view, &SONG)
}

fn press_with(h: &mut Harness<'_, SoundApp>, key: Key, modifiers: Modifiers) {
    h.event(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
    h.run_steps(1);
    h.event(Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers });
    h.run_steps(3);
}

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    press_with(h, key, Modifiers::NONE);
}

fn edited(h: &Harness<'_, SoundApp>) -> Option<ClipId> {
    soundcraft_engine::cmd::edited_midi_clip(h.state().engine.session())
}

fn said(h: &Harness<'_, SoundApp>) -> Vec<String> {
    h.query_all_by_role(Role::Status).filter(|n| n.accesskit_node().live() == Live::Polite).filter_map(|n| n.accesskit_node().label()).collect()
}

/// The menu button, whose name is the current pattern's.
fn menu<'a>(h: &'a Harness<'_, SoundApp>, name: &'a str) -> Node<'a> {
    h.get_by_role_and_label(Role::Button, name)
}

/// The song map's block, or the open menu's row, for the pattern named so.
fn block<'a>(h: &'a Harness<'_, SoundApp>, name: &'a str) -> Node<'a> {
    h.get_by_role_and_label(Role::RadioButton, name)
}

/// The open menu's row for the pattern named so. The map's blocks, named alike, are in the strip
/// beside the menu's button; the rows open below it.
fn row<'a>(h: &'a Harness<'_, SoundApp>, button: &str, name: &'a str) -> Option<Node<'a>> {
    let below = h.get_by_role_and_label(Role::Button, button).rect().bottom();
    h.query_all_by_role(Role::RadioButton).find(|n| n.accesskit_node().label().as_deref() == Some(name) && n.rect().top() >= below)
}

const STEP: &str = "Acoustic Snare (D1), step 1";
const FRET: &str = "string 1 (E4), fret 0";

/// The step or fret called `name`, whatever its state adds after it.
fn grid_cell<'a>(h: &'a Harness<'_, SoundApp>, name: &'a str) -> Node<'a> {
    h.get_by(move |n| {
        matches!(n.role(), Role::Cell | Role::Button) && n.label().is_some_and(|l| l.ends_with(name) || l.contains(&format!("{name},")))
    })
}

fn has_map(h: &Harness<'_, SoundApp>) -> bool {
    h.query_by_role_and_label(Role::RadioGroup, "Patterns on Drums").is_some()
}

#[test]
fn the_menu_switches_by_keyboard_and_gives_the_focus_back() {
    for view in VIEWS {
        let (mut h, ids) = harness_sized(700.0, view, &SONG);
        menu(&h, "Intro, bars 1 to 8").focus();
        h.run_steps(2);
        press(&mut h, Key::Enter);
        let current = row(&h, "Intro, bars 1 to 8", "Intro, bars 1 to 8").expect("the menu lists it");
        assert!(current.accesskit_node().is_focused(), "{view}: the menu opens on the current pattern");
        assert_eq!(current.accesskit_node().toggled(), Some(Toggled::True));
        press(&mut h, Key::ArrowDown);
        press(&mut h, Key::ArrowDown);
        assert_eq!(edited(&h), Some(ids[0]), "{view}: moving along the menu switches nothing");
        press(&mut h, Key::Enter);
        assert_eq!(edited(&h), Some(ids[2]), "{view}");
        assert!(menu(&h, "Fill, bar 25").accesskit_node().is_focused(), "{view}: the button, now named for the new pattern, has the focus");
        assert!(said(&h).iter().any(|w| w.contains("Fill, bar 25")), "{view}: the switch is announced: {:?}", said(&h));
        // Esc closes without a change and gives the focus back too.
        press(&mut h, Key::Enter);
        press(&mut h, Key::Escape);
        assert!(row(&h, "Fill, bar 25", "Intro, bars 1 to 8").is_none(), "{view}: Esc closes the menu");
        assert!(menu(&h, "Fill, bar 25").accesskit_node().is_focused(), "{view}");
        assert_eq!(edited(&h), Some(ids[2]), "{view}");
    }
}

#[test]
fn space_plays_after_a_pattern_is_chosen_with_the_mouse() {
    for view in VIEWS {
        let (mut h, ids) = harness_sized(700.0, view, &SONG);
        menu(&h, "Intro, bars 1 to 8").click();
        h.run_steps(3);
        row(&h, "Intro, bars 1 to 8", "Fill, bar 25").unwrap().click();
        h.run_steps(3);
        assert_eq!(edited(&h), Some(ids[2]), "{view}");
        assert!(!menu(&h, "Fill, bar 25").accesskit_node().is_focused(), "{view}: the button doesn't keep the keyboard");
        press(&mut h, Key::Space);
        assert!(row(&h, "Fill, bar 25", "Intro, bars 1 to 8").is_none(), "{view}: Space leaves the menu closed");
        assert!(h.state().is_playing(), "{view}: Space plays");
    }
}

#[test]
fn a_new_pattern_opens_its_name_to_type_over() {
    let (mut h, ids) = harness("step_grid");
    let name = |h: &Harness<'_, SoundApp>| {
        let id = edited(h).unwrap();
        h.state().engine.session().find_clip(id).unwrap().1.name.clone()
    };
    for (item, typed, key, renamed) in [("New", "Bridge", Key::Enter, true), ("Duplicate", "Coda", Key::Escape, false)] {
        h.state_mut().run("midi.pattern_select", json!({"clip": ids[0]})).unwrap();
        h.run_steps(2);
        menu(&h, "Intro, bars 1 to 8").click();
        h.run_steps(4);
        h.get_by_role_and_label(Role::Button, item).click();
        h.run_steps(4);
        let automatic = name(&h);
        assert!(!SONG.iter().any(|(.., n)| *n == automatic), "{item}: the automatic name is its own: {automatic}");
        assert!(h.get_by_role_and_label(Role::TextInput, "Pattern name").accesskit_node().is_focused(), "{item}");
        h.event(Event::Text(typed.into()));
        h.run_steps(2);
        press(&mut h, key);
        assert_eq!(name(&h), if renamed { typed.to_string() } else { automatic }, "{item} then {key:?}");
        assert!(h.query_by_role_and_label(Role::TextInput, "Pattern name").is_none(), "{item}: the field closes");
        let focused = h.query_all_by_role(Role::Button).find(|n| n.accesskit_node().is_focused()).and_then(|n| n.accesskit_node().label());
        assert!(focused.is_some_and(|l| l.starts_with(&name(&h))), "{item}: the menu button has the focus back");
    }
}

#[test]
fn a_name_being_typed_is_kept_when_the_editor_goes_out_of_sight() {
    let (mut h, _) = harness("step_grid");
    menu(&h, "Intro, bars 1 to 8").click();
    h.run_steps(4);
    h.get_by_role_and_label(Role::Button, "New").click();
    h.run_steps(4);
    h.event(Event::Text("Bridge".into()));
    h.run_steps(2);
    h.state_mut().run("window.midi_back", json!({})).unwrap();
    // Before another frame: a script may save next.
    let id = edited(&h).unwrap();
    assert_eq!(h.state().engine.session().find_clip(id).unwrap().1.name, "Bridge");
    h.run_steps(2);
    assert!(said(&h).iter().any(|w| w.contains("Bridge")), "said although the editor is gone: {:?}", said(&h));
}

#[test]
fn undo_and_redo_drop_a_name_being_typed_and_redo_still_works() {
    for moved in ["edit.undo", "edit.redo"] {
        let (mut h, ids) = harness("step_grid");
        let name = |h: &Harness<'_, SoundApp>, id| h.state().engine.session().find_clip(id).unwrap().1.name.clone();
        for new in ["Verse A", "Verse B"] {
            h.state_mut().run("clip.rename", json!({"clip": ids[1], "name": new})).unwrap();
        }
        if moved == "edit.redo" {
            for _ in 0..2 {
                h.state_mut().run("edit.undo", json!({})).unwrap();
            }
        }
        h.state_mut().run("midi.pattern_select", json!({"clip": ids[0]})).unwrap();
        h.run_steps(2);
        menu(&h, "Intro, bars 1 to 8").click();
        h.run_steps(4);
        h.get_by_role_and_label(Role::Button, "Rename...").click();
        h.run_steps(4);
        h.event(Event::Text("Bridge".into()));
        h.run_steps(2);
        h.state_mut().run(moved, json!({})).unwrap();
        h.run_steps(2);
        assert!(h.query_by_role_and_label(Role::TextInput, "Pattern name").is_none(), "{moved}: the field closes");
        // Leaving the editor would keep a name still being typed.
        h.state_mut().run("window.midi_back", json!({})).unwrap();
        h.run_steps(2);
        assert_eq!((name(&h, ids[0]), name(&h, ids[1])), ("Intro".into(), "Verse A".into()), "{moved}: the session is as it left it");
        h.state_mut().run("edit.redo", json!({})).unwrap();
        assert_eq!(name(&h, ids[1]), "Verse B", "{moved}: Redo still goes on");
    }
}

#[test]
fn alt_up_and_down_switch_in_every_view_and_leave_the_grid_cursor() {
    for view in VIEWS {
        let (mut h, ids) = harness(view);
        press_with(&mut h, Key::ArrowDown, Modifiers::ALT);
        assert_eq!(edited(&h), Some(ids[1]), "{view}: next, with nothing focused");
        press_with(&mut h, Key::ArrowUp, Modifiers::ALT);
        assert_eq!(edited(&h), Some(ids[0]), "{view}: previous");
        press_with(&mut h, Key::ArrowUp, Modifiers::ALT);
        assert_eq!(edited(&h), Some(ids[0]), "{view}: the first pattern has none before it");
        assert!(said(&h).iter().any(|w| w.contains("first pattern")), "{view}: and that is said: {:?}", said(&h));
    }
    // A focused step or fret keeps the keyboard but not these keys: the pattern changes, the cursor stays.
    for (view, cell) in [("step_grid", STEP), ("fretboard", FRET)] {
        let (mut h, ids) = harness(view);
        grid_cell(&h, cell).click();
        h.run_steps(3);
        assert!(grid_cell(&h, cell).accesskit_node().is_focused(), "{view}");
        for (key, pattern) in [(Key::ArrowDown, ids[1]), (Key::ArrowDown, ids[2]), (Key::ArrowUp, ids[1])] {
            press_with(&mut h, key, Modifiers::ALT);
            assert_eq!(edited(&h), Some(pattern), "{view}: Alt with {key:?}");
            assert!(grid_cell(&h, cell).accesskit_node().is_focused(), "{view}: the focus stays on the same cell");
        }
    }
}

/// Select All reaches every pattern, and the editor stays on the one it has open (#3293).
#[test]
fn after_select_all_alt_down_goes_on_from_the_open_pattern() {
    for view in VIEWS {
        let (mut h, ids) = harness(view);
        press_with(&mut h, Key::ArrowDown, Modifiers::ALT);
        h.state_mut().run("edit.select_all", json!({})).unwrap();
        h.run_steps(3);
        press_with(&mut h, Key::ArrowDown, Modifiers::ALT);
        assert_eq!(edited(&h), Some(ids[2]), "{view}");
    }
}

/// The list says the pattern the editor has open is the current one, also after Select All and without parameters.
#[test]
fn a_script_gets_the_open_pattern_as_the_current_one() {
    let (mut h, ids) = harness("piano_roll");
    press_with(&mut h, Key::ArrowDown, Modifiers::ALT);
    h.state_mut().run("edit.select_all", json!({})).unwrap();
    h.run_steps(3);
    for params in [json!({}), serde_json::Value::Null] {
        assert_eq!(h.state_mut().run("midi.patterns", params).unwrap()["current"], json!(ids[1]));
    }
    h.state_mut().run("midi.pattern_next", serde_json::Value::Null).unwrap();
    h.run_steps(3);
    assert_eq!(edited(&h), Some(ids[2]));
}

#[test]
fn alt_down_is_left_alone_while_typing_and_with_the_editor_closed() {
    let (mut h, ids) = harness("piano_roll");
    menu(&h, "Intro, bars 1 to 8").click();
    h.run_steps(4);
    h.get_by_role_and_label(Role::Button, "Rename...").click();
    h.run_steps(4);
    press_with(&mut h, Key::ArrowDown, Modifiers::ALT);
    assert_eq!(edited(&h), Some(ids[0]), "the name field has the keyboard");
    press(&mut h, Key::Escape);
    h.state_mut().ui.show_midi_editor = false;
    h.run_steps(4);
    press_with(&mut h, Key::ArrowDown, Modifiers::ALT);
    assert_eq!(edited(&h), Some(ids[0]), "with the editor closed the keys don't move the edit selection");
}

#[test]
fn a_click_on_the_map_edits_the_block_under_it_even_a_thin_one() {
    let (mut h, ids) = harness("step_grid");
    let fill = block(&h, "Fill, bar 25").rect();
    let song = block(&h, "Intro, bars 1 to 8").rect().union(block(&h, "Chorus, bars 26 to 49").rect());
    assert!(fill.width() > 1.3 * song.width() / 49.0, "a bar's target is wider than a bar: {} of {}", fill.width(), song.width());
    for (name, id) in [("Fill, bar 25", ids[2]), ("Verse, bars 9 to 24", ids[1]), ("Chorus, bars 26 to 49", ids[3])] {
        block(&h, name).click();
        h.run_steps(3);
        assert_eq!(edited(&h), Some(id), "{name}");
        assert_eq!(block(&h, name).accesskit_node().toggled(), Some(Toggled::True), "{name} is the current one");
    }
}

#[test]
fn a_long_pattern_is_clicked_past_the_short_one_over_it() {
    let (mut h, ids) = harness_sized(1600.0, "step_grid", &[(0, 40, "Pad"), (60, 4, "Fill")]);
    // Placed over the time-locked pad, the fill leaves it whole.
    h.state_mut().run("clip.time_lock", json!({"clips": [ids[0]]})).unwrap();
    h.state_mut().run("edit.move_clips", json!({"clips": [ids[1]], "to": 8 * BAR})).unwrap();
    h.state_mut().run("edit.select", json!({"clips": [ids[1]]})).unwrap();
    h.run_steps(5);
    let fill = block(&h, "Fill, bars 9 to 12").rect();
    let at = fill.right_center() + vec2(2.0 * fill.width(), 0.0);
    h.event(Event::PointerMoved(at));
    h.run_steps(1);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
    h.run_steps(3);
    assert_eq!(edited(&h), Some(ids[0]), "the pad shows there, after the fill");
}

#[test]
fn the_map_is_one_tab_stop_walked_with_the_arrows() {
    let (mut h, ids) = harness("step_grid");
    block(&h, "Intro, bars 1 to 8").focus();
    h.run_steps(2);
    press(&mut h, Key::ArrowRight);
    press(&mut h, Key::ArrowRight);
    assert!(block(&h, "Fill, bar 25").accesskit_node().is_focused(), "the arrows move along the song");
    assert_eq!(edited(&h), Some(ids[0]), "without switching");
    press(&mut h, Key::End);
    press(&mut h, Key::Enter);
    assert_eq!(edited(&h), Some(ids[3]), "Enter edits the block reached");
    assert!(block(&h, "Chorus, bars 26 to 49").accesskit_node().is_focused(), "and it keeps the focus");
    press(&mut h, Key::Tab);
    let still = SONG.iter().any(|(_, _, name)| {
        h.query_all_by_role(Role::RadioButton)
            .any(|n| n.accesskit_node().is_focused() && n.accesskit_node().label().is_some_and(|l| l.starts_with(&format!("{name}, bar"))))
    });
    assert!(!still, "Tab leaves the map");
}

/// The map shares the title strip with the pattern menu and the note count, whose widths change as
/// the editor narrows. Once gone, the map must not come back.
#[test]
fn as_the_editor_narrows_the_map_goes_once_and_stays_away() {
    for view in VIEWS {
        let shown: Vec<(u16, bool)> = (0..=16).map(|i| 2300 - i * 120).map(|w| (w, has_map(&harness_sized(f32::from(w), view, &SONG).0))).collect();
        // The Step Sequencer has no note count in the strip, so there the map fits at any width.
        let goes = view != "step_grid";
        assert!(shown[0].1 && shown[shown.len() - 1].1 != goes, "{view}: the sweep covers both: {shown:?}");
        assert_eq!(shown.windows(2).filter(|w| w[0].1 != w[1].1).count(), usize::from(goes), "{view}: {shown:?}");
    }
}

#[test]
fn switching_brings_the_pattern_into_the_timelines_view() {
    let (mut h, ids) = harness("step_grid");
    h.state_mut().run("view.zoom_set", json!({"samples_per_px": 1000.0})).unwrap();
    h.run_steps(2);
    let shown = |h: &Harness<'_, SoundApp>| {
        let [x0, _, x1, _] = h.state().edit_layout.timeline;
        let z = &h.state().engine.session().edit.zoom;
        z.scroll..z.scroll + (f64::from(x1 - x0) * z.samples_per_px) as i64
    };
    assert!(!shown(&h).contains(&(24 * BAR)), "the fill starts out of view: {:?}", shown(&h));
    block(&h, "Fill, bar 25").click();
    h.run_steps(3);
    assert_eq!(edited(&h), Some(ids[2]));
    assert!(shown(&h).contains(&(24 * BAR)) && shown(&h).contains(&(25 * BAR - 1)), "{:?}", shown(&h));
    // One already in view moves nothing.
    let before = shown(&h);
    h.state_mut().run("midi.pattern_select", json!({"clip": ids[2]})).unwrap();
    h.run_steps(2);
    assert_eq!(shown(&h), before);
}

/// From a focused step or fret, by every way there is to switch or add a pattern: playback goes on where it is.
#[test]
fn switching_while_playing_leaves_playback_alone() {
    for (view, cell) in [("step_grid", STEP), ("fretboard", FRET)] {
        let (mut h, ids) = harness(view);
        grid_cell(&h, cell).click();
        h.run_steps(3);
        press(&mut h, Key::Space);
        assert!(h.state().is_playing(), "{view}: Space plays from the focused cell");
        // Well away from the start of any pattern, so a jump to one shows.
        for _ in 0..600 {
            if h.state().engine.transport.position > BAR {
                break;
            }
            h.run_steps(1);
        }
        assert!(h.state().engine.transport.position > BAR, "{view}: playback runs");
        type Switch = fn(&mut Harness<'_, SoundApp>);
        let ways: [(&str, Switch, Option<ClipId>); 6] = [
            ("Alt+Down", |h| press_with(h, Key::ArrowDown, Modifiers::ALT), Some(ids[1])),
            ("Alt+Up", |h| press_with(h, Key::ArrowUp, Modifiers::ALT), Some(ids[0])),
            ("the map", |h| block(h, "Chorus, bars 26 to 49").click(), Some(ids[3])),
            (
                "the menu",
                |h| {
                    menu(h, "Chorus, bars 26 to 49").focus();
                    h.run_steps(2);
                    for key in [Key::Enter, Key::ArrowUp, Key::Enter] {
                        press(h, key);
                    }
                },
                Some(ids[2]),
            ),
            ("Duplicate", |h| drop(h.state_mut().run("midi.pattern_duplicate", json!({})).unwrap()), None),
            ("New", |h| drop(h.state_mut().run("midi.pattern_new", json!({})).unwrap()), None),
        ];
        for (way, switch, to) in ways {
            let (from, before) = (edited(&h), h.state().engine.transport.position);
            switch(&mut h);
            h.run_steps(2);
            assert!(to.map_or(edited(&h) != from, |to| edited(&h) == Some(to)), "{view}, {way}: the pattern changes");
            let after = h.state().engine.transport.position;
            assert!(h.state().is_playing(), "{view}, {way}: still playing");
            assert!((1..BAR / 2).contains(&(after - before)), "{view}, {way}: from {before} playback went to {after}");
        }
    }
}

/// One long pattern under another: each is clicked in every part that shows, also behind the shorter ones.
#[test]
fn every_part_of_patterns_inside_each_other_is_clicked() {
    let (mut h, ids) = harness_sized(1600.0, "step_grid", &[(0, 90, "Pad"), (95, 10, "Outro"), (110, 30, "Verse"), (150, 4, "Fill")]);
    // Placed over a time-locked pattern, the next one leaves it whole.
    for (under, over, to) in [(0, 2, 10), (2, 3, 20)] {
        h.state_mut().run("clip.time_lock", json!({"clips": [ids[under]]})).unwrap();
        h.state_mut().run("edit.move_clips", json!({"clips": [ids[over]], "to": to * BAR})).unwrap();
    }
    let mut wrong = Vec::new();
    for (bar, shows) in [(5.0, 0), (15.0, 2), (22.0, 3), (30.0, 2), (50.0, 0), (80.0, 0)] {
        h.state_mut().run("edit.select", json!({"clips": [ids[1]]})).unwrap();
        h.run_steps(5);
        let (pad, outro) = (block(&h, "Pad, bars 1 to 90").rect(), block(&h, "Outro, bars 96 to 105").rect());
        let pos = pad.left_center() + vec2((outro.right() - pad.left()) * bar / 105.0, 0.0);
        h.event(Event::PointerMoved(pos));
        h.run_steps(1);
        for pressed in [true, false] {
            h.event(Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            h.run_steps(1);
        }
        h.run_steps(3);
        if edited(&h) != Some(ids[shows]) {
            wrong.push(bar);
        }
    }
    assert!(wrong.is_empty(), "another pattern shows at bars {wrong:?}");
}
