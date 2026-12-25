//! The unit tests of `native_menu.rs`. They sit beside it, not in it, because
//! `tests/native_menu_appkit.rs` builds that file into a test without libtest's harness, where
//! test helpers would be dead code.

use crate::native_menu::{KEY_WAIT, OtherViewports, route_keys};
use eframe::ViewportHooks as _;
use std::sync::atomic::Ordering;
use std::time::Instant;

fn input(viewport_id: egui::ViewportId, focused: bool) -> egui::RawInput {
    egui::RawInput { viewport_id, focused, ..Default::default() }
}

fn others() -> OtherViewports {
    OtherViewports { paste_text: || Some("pasted".to_owned()), ..Default::default() }
}

/// The same while a text field has the keyboard in the other window.
fn others_typing() -> OtherViewports {
    OtherViewports { text_focused: true.into(), ..others() }
}

fn mix() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("mix")
}

const COPY: (egui::Key, egui::Modifiers) = (egui::Key::C, egui::Modifiers::COMMAND);
const PASTE: (egui::Key, egui::Modifiers) = (egui::Key::V, egui::Modifiers::COMMAND);

/// What a window gets for a key equivalent: its key's press and release, ⌘C's too (a copy event
/// would reach a text field but not the session's clips).
fn pressed((key, modifiers): (egui::Key, egui::Modifiers)) -> Vec<egui::Event> {
    let event = |pressed| egui::Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers };
    vec![event(true), event(false)]
}

#[test]
fn a_press_or_a_click_in_another_window_refreshes_the_menu() {
    let others = others();
    let mut idle = input(mix(), true);
    idle.events.push(egui::Event::PointerMoved(egui::Pos2::ZERO));
    others.raw_input(&egui::Context::default(), &mut idle);
    assert!(!others.acted.load(Ordering::Relaxed), "moving the pointer changes nothing in the menu");
    let mut click = input(mix(), true);
    click.events.push(egui::Event::PointerButton {
        pos: egui::Pos2::ZERO,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    others.raw_input(&egui::Context::default(), &mut click);
    assert!(others.acted.swap(false, Ordering::Relaxed), "a click may");
    // A menu key this window takes counts too.
    route_keys(&others, &mut input(egui::ViewportId::ROOT, false), vec![COPY]);
    others.raw_input(&egui::Context::default(), &mut input(mix(), true));
    assert!(others.acted.load(Ordering::Relaxed), "and so may a key equivalent");
}

#[test]
fn key_equivalents_reach_the_focused_mix_window_once() {
    let others = others();
    // The main window doesn't have the keyboard: the key waits.
    let mut main = input(egui::ViewportId::ROOT, false);
    route_keys(&others, &mut main, vec![COPY]);
    assert!(main.events.is_empty());
    // Neither the main window's own hook call nor an unfocused window takes it.
    let mut main = input(egui::ViewportId::ROOT, false);
    others.raw_input(&egui::Context::default(), &mut main);
    let mut unfocused = input(mix(), false);
    others.raw_input(&egui::Context::default(), &mut unfocused);
    assert!(main.events.is_empty() && unfocused.events.is_empty());
    // The window with the keyboard gets it, once.
    let mut focused = input(mix(), true);
    others.raw_input(&egui::Context::default(), &mut focused);
    assert_eq!(focused.events, pressed(COPY));
    let mut again = input(mix(), true);
    others.raw_input(&egui::Context::default(), &mut again);
    assert!(again.events.is_empty());
}

#[test]
fn paste_in_the_mix_window_inserts_the_pasteboard_text() {
    let others = others_typing();
    route_keys(&others, &mut input(egui::ViewportId::ROOT, false), vec![PASTE]);
    let mut focused = input(mix(), true);
    others.raw_input(&egui::Context::default(), &mut focused);
    assert_eq!(focused.events, vec![egui::Event::Paste("pasted".to_owned())]);
}

/// With no text field to type in, ⌘V is the session's paste, so it has to arrive as the key.
#[test]
fn paste_in_another_window_without_a_text_field_stays_a_key() {
    let others = others();
    route_keys(&others, &mut input(egui::ViewportId::ROOT, false), vec![PASTE]);
    let mut focused = input(mix(), true);
    others.raw_input(&egui::Context::default(), &mut focused);
    assert_eq!(focused.events, pressed(PASTE));
}

#[test]
fn paste_in_the_mix_window_is_cleaned_like_the_main_windows() {
    let paste = |paste_text: fn() -> Option<String>| {
        let others = OtherViewports { paste_text, ..others_typing() };
        route_keys(&others, &mut input(egui::ViewportId::ROOT, false), vec![PASTE]);
        let mut focused = input(mix(), true);
        others.raw_input(&egui::Context::default(), &mut focused);
        focused.events
    };
    assert_eq!(paste(|| Some("a\r\nb".to_owned())), vec![egui::Event::Paste("a\nb".to_owned())]);
    assert!(paste(|| Some(String::new())).is_empty());
    assert!(paste(|| None).is_empty());
}

#[test]
fn key_equivalents_no_window_took_in_time_are_dropped() {
    let others = others();
    let long_ago = Instant::now().checked_sub(KEY_WAIT * 2).unwrap();
    others.waiting.lock().unwrap().push((long_ago, COPY.0, COPY.1));
    let mut focused = input(mix(), true);
    others.raw_input(&egui::Context::default(), &mut focused);
    assert!(focused.events.is_empty());
    assert!(others.waiting.lock().unwrap().is_empty());
}

#[test]
fn key_equivalents_go_to_the_main_window_when_it_has_the_keyboard() {
    let others = others();
    // A key still waiting from before is dropped once the main window has the keyboard.
    route_keys(&others, &mut input(egui::ViewportId::ROOT, false), vec![PASTE]);
    let mut main = input(egui::ViewportId::ROOT, true);
    route_keys(&others, &mut main, vec![COPY]);
    assert_eq!(main.events, pressed(COPY));
    let mut focused = input(mix(), true);
    others.raw_input(&egui::Context::default(), &mut focused);
    assert!(focused.events.is_empty());
}

/// The keys that choose the highlighted item of an open menu are not the key of the item they choose,
/// whatever modifiers are held with them; any other key is left to AppKit's match of the item's own.
#[test]
fn return_enter_and_space_are_the_keys_that_choose_an_open_menu_item() {
    use crate::native_menu::choosing_key;
    assert_eq!(choosing_key("\r"), Some(egui::Key::Enter));
    assert_eq!(choosing_key("\u{3}"), Some(egui::Key::Enter));
    assert_eq!(choosing_key(" "), Some(egui::Key::Space));
    for chars in ["s", "1", "=", "\u{f703}", "\t", ""] {
        assert_eq!(choosing_key(chars), None, "{chars:?}");
    }
}
