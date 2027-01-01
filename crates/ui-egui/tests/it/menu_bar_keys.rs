//! The in-window menu bar, drawn by the shared craft-menu bar: it works by keyboard (#1814), each row tells assistive
//! technology what it is, and a picked row runs as a click on the old bar did.

use egui::accesskit::{Role, Toggled};
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use soundcraft_ui_egui::{Services, SoundApp};

fn harness() -> Harness<'static, SoundApp> {
    harness_sized(vec2(1400.0, 900.0))
}

/// A window of `size`: tall enough, a long menu shows every row unclipped.
fn harness_sized(size: egui::Vec2) -> Harness<'static, SoundApp> {
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless_linux).with_size(size).build_ui_state(
        |ui, app: &mut SoundApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    run(&mut h, 4);
    h
}

/// One frame in the host's order (`apps/soundcraft/src/main.rs`): the raw-input hook, then `before_input` (where the
/// runtime hands over the rows picked last frame).
fn step(h: &mut Harness<'_, SoundApp>) {
    let mut raw = std::mem::take(h.input_mut());
    let ctx = h.ctx.clone();
    h.state_mut().raw_input_hook(&ctx, &mut raw);
    h.state_mut().before_input(&ctx, &raw);
    *h.input_mut() = raw;
    h.step();
}

/// One host event, in a frame of its own. Keys and clicks go in as the window's raw input, as a real key does: the
/// runtime takes F10, Alt and the bar's keys out of egui's input, so a key queued as a scripted gesture
/// (`SoundApp::synthetic`) never counts as delivered and is sent again on every pass.
fn send(h: &mut Harness<'_, SoundApp>, event: Event) {
    h.input_mut().events.push(event);
    step(h);
}

fn run(h: &mut Harness<'_, SoundApp>, frames: usize) {
    for _ in 0..frames {
        step(h);
    }
}

fn key(h: &mut Harness<'_, SoundApp>, key: Key, modifiers: Modifiers) {
    if modifiers != Modifiers::NONE {
        send(h, Event::ModifiersChanged(modifiers));
    }
    send(h, Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers });
    send(h, Event::Key { key, physical_key: Some(key), pressed: false, repeat: false, modifiers });
    if modifiers != Modifiers::NONE {
        send(h, Event::ModifiersChanged(Modifiers::NONE));
    }
    run(h, 3);
}

/// Alt pressed and released with no other key.
fn lone_alt(h: &mut Harness<'_, SoundApp>) {
    send(h, Event::ModifiersChanged(Modifiers::ALT));
    send(h, Event::ModifiersChanged(Modifiers::NONE));
    run(h, 3);
}

/// A mouse click on the row or title labelled `label`: move, press and release in frames of their own.
fn click(h: &mut Harness<'_, SoundApp>, label: &str) {
    let at = h.get_by_label(label).rect().center();
    let pressed = |pressed| Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    for event in [Event::PointerMoved(at), pressed(true), pressed(false)] {
        send(h, event);
    }
    run(h, 4);
}

fn shown(h: &Harness<'_, SoundApp>, label: &str) -> bool {
    h.query_by_label(label).is_some()
}

/// The menu titles, in bar order.
const TITLES: &[&str] = &["SoundCraft", "File", "Edit", "View", "Track", "Clip", "Event", "AudioSuite", "Options", "Setup", "Window"];

fn focused_title(h: &Harness<'_, SoundApp>) -> Option<&'static str> {
    TITLES.iter().copied().find(|t| h.query_by_label(t).is_some_and(|n| n.accesskit_node().is_focused()))
}

#[test]
fn f10_then_down_opens_the_first_menu() {
    let mut h = harness();
    assert!(!shown(&h, "About SoundCraft"));
    key(&mut h, Key::F10, Modifiers::NONE);
    assert_eq!(focused_title(&h), Some("SoundCraft"), "F10 puts the focus on the first title");
    key(&mut h, Key::ArrowDown, Modifiers::NONE);
    assert!(shown(&h, "About SoundCraft"), "Down opens the focused title's menu");
}

#[test]
fn a_lone_alt_focuses_the_bar() {
    let mut h = harness();
    lone_alt(&mut h);
    assert!(focused_title(&h).is_some(), "a lone Alt puts the focus on a title");
}

#[test]
fn alt_with_a_letter_opens_that_menu() {
    let mut h = harness();
    key(&mut h, Key::E, Modifiers::ALT);
    assert!(shown(&h, "Cut Special"), "Alt+E opens Edit");
}

/// SoundCraft's own Alt+letter shortcuts come before the bar's access keys: Alt+L is Loop Record, not a menu.
#[test]
fn an_alt_letter_shortcut_still_runs() {
    let mut h = harness();
    let before = h.state().engine.session().edit.loop_record;
    key(&mut h, Key::L, Modifiers::ALT);
    assert_ne!(h.state().engine.session().edit.loop_record, before, "Alt+L toggled Loop Record");
    assert!(focused_title(&h).is_none(), "and left the bar alone");
}

/// An Alt+letter shortcut whose command cannot run now (Alt+T Transpose, with nothing selected) is still its shortcut's
/// key: it goes to SoundCraft, not to the bar as the access key of the Track menu.
#[test]
fn an_alt_letter_shortcut_that_cannot_run_does_not_open_a_menu() {
    let mut h = harness();
    h.state_mut().run("edit.select", serde_json::json!({"tracks": [], "clips": []})).expect("the selection is cleared");
    run(&mut h, 2);
    let transpose = soundcraft_engine::find_command("event.transpose").expect("the command exists");
    assert!((transpose.enabled)(&h.state().engine).is_err(), "nothing is selected to transpose");
    key(&mut h, Key::T, Modifiers::ALT);
    assert!(!shown(&h, "Instrument"), "Alt+T did not open Track");
    assert!(focused_title(&h).is_none(), "and left the bar alone");
}

#[test]
fn escape_gives_the_focus_back() {
    let mut h = harness();
    let before = h.ctx.memory(|m| m.focused());
    key(&mut h, Key::F10, Modifiers::NONE);
    assert!(focused_title(&h).is_some());
    key(&mut h, Key::Escape, Modifiers::NONE);
    assert!(focused_title(&h).is_none(), "Escape leaves the bar");
    assert_eq!(h.ctx.memory(|m| m.focused()), before, "and the focus goes back where it was");
}

/// The titles are no Tab stops (#1814): Tab moves the keyboard through the window and never lands on the bar, which
/// F10 and a lone Alt reach instead.
#[test]
fn the_titles_are_no_tab_stops() {
    let mut h = harness();
    let mut titles = std::collections::BTreeSet::new();
    let mut focused = std::collections::BTreeSet::new();
    for _ in 0..60 {
        key(&mut h, Key::Tab, Modifiers::NONE);
        if let Some(t) = focused_title(&h) {
            titles.insert(t);
        }
        if let Some(id) = h.ctx.memory(|m| m.focused()) {
            focused.insert(format!("{id:?}"));
        }
    }
    assert!(focused.len() > 1, "Tab moves the keyboard between controls: {focused:?}");
    assert!(titles.is_empty(), "Tab never stops on a menu title: {titles:?}");
}

#[test]
fn rows_expose_role_name_and_state() {
    let mut h = harness();
    key(&mut h, Key::W, Modifiers::ALT);
    let separate = h.get_by_label("Mix in Separate Window");
    let node = separate.accesskit_node();
    assert_eq!(node.toggled(), Some(Toggled::False), "Mix in Separate Window is a check row, off");
    assert!(!node.is_disabled());
    assert!(matches!(node.role(), Role::MenuItemCheckBox | Role::CheckBox), "check row role: {:?}", node.role());
    let transport = h.get_by(|n| n.role() != Role::Button && n.label().is_some_and(|l| l.contains("Transport")));
    assert!(matches!(transport.accesskit_node().role(), Role::MenuItem | Role::MenuItemCheckBox), "{:?}", transport.accesskit_node().role());
    key(&mut h, Key::Escape, Modifiers::NONE);
    key(&mut h, Key::E, Modifiers::ALT);
    let undo = h.get_by_label("Can't Undo");
    assert!(undo.accesskit_node().is_disabled(), "a fresh session has nothing to undo");
    key(&mut h, Key::Escape, Modifiers::NONE);
    h.state_mut().run("track.new", serde_json::json!({"kind": "audio"})).expect("a track is added");
    run(&mut h, 2);
    key(&mut h, Key::E, Modifiers::ALT);
    // The row names the step ("Undo New Track"); "Undo History" is another row.
    let undo = h.get_by(|n| n.label().is_some_and(|l| l.starts_with("Undo ") && l != "Undo History"));
    assert!(!undo.accesskit_node().is_disabled(), "with a step to undo, Undo is enabled: SoundCraft gives the runtime its state");
}

#[test]
fn a_picked_row_runs_its_command() {
    // The Window menu is taller than the default window, which clips its last rows (`long_menu_scroll`).
    let mut h = harness_sized(vec2(1400.0, 2000.0));
    assert!(!h.state().ui.mix_separate);
    key(&mut h, Key::W, Modifiers::ALT);
    click(&mut h, "Mix in Separate Window");
    assert!(h.state().ui.mix_separate, "the row turned Mix in Separate Window on");
}

/// The demo's Keys track (an instrument track) selected, then Track › Instrument opened by mouse.
fn open_instrument(h: &mut Harness<'_, SoundApp>) {
    h.state_mut().run("edit.select", serde_json::json!({"tracks": ["Keys"]})).expect("Keys is selected");
    run(h, 2);
    click(h, "Track");
    click(h, "Instrument");
}

/// The built-in instruments' names, by the plugin id each one sets.
fn built_in_instruments() -> Vec<(&'static str, &'static str)> {
    soundcraft_dsp::plugins().iter().filter(|p| p.is_instrument).map(|p| (p.id, p.name)).collect()
}

fn keys_instrument(h: &Harness<'_, SoundApp>) -> Option<String> {
    let s = h.state().engine.session();
    s.tracks.iter().find(|t| t.name == "Keys").and_then(|t| t.instrument.as_ref()).map(|i| i.plugin.clone())
}

/// Track › Instrument is the app's own body (craft-libs custom content): a search field and the instruments as rows.
#[test]
fn the_instrument_menu_shows_a_search_field_and_picks_an_instrument() {
    let mut h = harness_sized(vec2(1400.0, 2000.0));
    open_instrument(&mut h);
    let search = h.get_by_label("Search instruments…");
    assert!(matches!(search.accesskit_node().role(), Role::SearchInput | Role::TextInput), "{:?}", search.accesskit_node().role());
    let current = keys_instrument(&h);
    let current_name = built_in_instruments().into_iter().find(|(id, _)| Some(*id) == current.as_deref()).map(|(_, n)| n);
    if let Some(name) = current_name {
        assert!(h.get_all_by_label(name).any(|n| n.accesskit_node().role() != Role::MenuItem), "the current instrument heads the menu");
    }
    let (id, name) = built_in_instruments().into_iter().find(|(id, _)| Some(*id) != current.as_deref()).expect("another built-in instrument");
    let row = h.get_by_label_contains(name);
    assert!(matches!(row.accesskit_node().role(), Role::MenuItem | Role::MenuItemCheckBox), "{:?}", row.accesskit_node().role());
    let label = row.accesskit_node().label().unwrap_or_default();
    click(&mut h, &label);
    assert_eq!(keys_instrument(&h).as_deref(), Some(id), "the picked row set the track's instrument");
}

/// Typing in the search field narrows the rows to the matches, and a search with none says so.
#[test]
fn typing_in_the_instrument_search_narrows_the_list() {
    let mut h = harness_sized(vec2(1400.0, 2000.0));
    open_instrument(&mut h);
    let all = built_in_instruments();
    let (_, keep) = all[0];
    click(&mut h, "Search instruments…");
    send(&mut h, Event::Text(keep.to_string()));
    run(&mut h, 3);
    assert!(h.query_by_label_contains(keep).is_some(), "the match stays");
    for (_, other) in
        all.iter().skip(1).filter(|(_, n)| !n.to_lowercase().contains(&keep.to_lowercase()) && !keep.to_lowercase().contains(&n.to_lowercase()))
    {
        assert!(h.query_by_label_contains(other).is_none(), "{other} is not a match for {keep}");
    }
    send(&mut h, Event::Text("zzqx-no-such-instrument".into()));
    run(&mut h, 3);
    assert!(shown(&h, "No matches"));
}

/// With no instrument track selected, Track › Instrument is a disabled row.
#[test]
fn the_instrument_row_is_disabled_without_an_instrument_track() {
    let mut h = harness();
    h.state_mut().run("edit.select_none", serde_json::json!({})).ok();
    h.state_mut().run("edit.select", serde_json::json!({"tracks": ["Kick"]})).expect("Kick is selected");
    run(&mut h, 2);
    click(&mut h, "Track");
    assert!(h.get_by_label("Instrument").accesskit_node().is_disabled());
}

/// Move to and Copy to list the other instrument tracks, as the Mix window's picker does; a Copy to row copies the
/// instrument onto that track.
#[test]
fn the_instrument_menu_copies_the_instrument_to_another_track() {
    let mut h = harness_sized(vec2(1400.0, 2000.0));
    open_instrument(&mut h);
    assert!(shown(&h, "Move to") && shown(&h, "Copy to"));
    let rows: Vec<egui::Rect> = h.get_all_by_label("Lead").filter(|n| n.accesskit_node().role() == Role::MenuItem).map(|n| n.rect()).collect();
    assert_eq!(rows.len(), 2, "Lead under Move to and under Copy to");
    let at = rows.iter().max_by(|a, b| a.top().total_cmp(&b.top())).unwrap().center();
    let pressed = |pressed| Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    for event in [Event::PointerMoved(at), pressed(true), pressed(false)] {
        send(&mut h, event);
    }
    run(&mut h, 4);
    let s = h.state().engine.session();
    let plugin = |name: &str| s.tracks.iter().find(|t| t.name == name).and_then(|t| t.instrument.as_ref()).map(|i| i.plugin.clone());
    assert!(plugin("Keys").is_some(), "a copy leaves Keys its instrument");
    assert_eq!(plugin("Lead"), plugin("Keys"), "and Lead now has the same one");
}

/// A picked row runs at the start of the next frame, in `before_input`, before `logic` drains the control channel: a
/// request sent after a scripted click sees what the row did.
#[test]
fn a_picked_row_runs_before_the_next_frames_logic() {
    let mut h = harness_sized(vec2(1400.0, 2000.0));
    key(&mut h, Key::W, Modifiers::ALT);
    let at = h.get_by_label("Mix in Separate Window").rect().center();
    let pressed = |pressed| Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    for event in [Event::PointerMoved(at), pressed(true), pressed(false)] {
        send(&mut h, event);
    }
    // The release's frame has run; only the next frame's input hooks now, no pass.
    let mut raw = std::mem::take(h.input_mut());
    let ctx = h.ctx.clone();
    h.state_mut().raw_input_hook(&ctx, &mut raw);
    h.state_mut().before_input(&ctx, &raw);
    assert!(h.state().ui.mix_separate, "the row ran before the frame's passes");
}

/// F10, Alt and Alt with a letter stay with an open dialog.
#[test]
fn a_dialog_keeps_the_keyboard_from_the_menu_bar() {
    let mut h = harness();
    let app = h.state_mut();
    assert!(app.dialogs.open_for_command(&app.engine, "track.new"));
    run(&mut h, 3);
    assert_eq!(h.state().dialogs.open_name(), Some("new_tracks"));
    key(&mut h, Key::E, Modifiers::ALT);
    assert!(!shown(&h, "Cut Special"), "Alt+E opens no menu while a dialog is open");
    key(&mut h, Key::F10, Modifiers::NONE);
    assert_eq!(focused_title(&h), None, "F10 leaves the focus in the dialog");
    assert_eq!(h.state().dialogs.open_name(), Some("new_tracks"), "the dialog is still open");
}
