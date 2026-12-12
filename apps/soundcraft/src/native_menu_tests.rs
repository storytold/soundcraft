//! The unit tests of `native_menu.rs`. They sit beside it, not in it, because
//! `tests/native_menu_appkit.rs` builds that file into a test without libtest's harness, where
//! test helpers would be dead code.

use crate::native_menu::{KEY_WAIT, OtherViewports, route_keys};
use eframe::ViewportHooks as _;
use std::sync::Mutex;
use std::time::Instant;

fn input(viewport_id: egui::ViewportId, focused: bool) -> egui::RawInput {
    egui::RawInput { viewport_id, focused, ..Default::default() }
}

fn others() -> OtherViewports {
    OtherViewports { waiting: Mutex::default(), paste_text: || Some("pasted".to_owned()) }
}

fn mix() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("mix")
}

const COPY: (egui::Key, egui::Modifiers) = (egui::Key::C, egui::Modifiers::COMMAND);
const PASTE: (egui::Key, egui::Modifiers) = (egui::Key::V, egui::Modifiers::COMMAND);

#[test]
fn key_equivalents_reach_the_focused_mix_window_once() {
    let ctx = egui::Context::default();
    let others = others();
    // The main window doesn't have the keyboard: the key waits.
    let mut main = input(egui::ViewportId::ROOT, false);
    route_keys(&others, &ctx, &mut main, vec![COPY]);
    assert!(main.events.is_empty());
    // Neither the main window's own hook call nor an unfocused window takes it.
    let mut main = input(egui::ViewportId::ROOT, false);
    others.raw_input(&ctx, &mut main);
    let mut unfocused = input(mix(), false);
    others.raw_input(&ctx, &mut unfocused);
    assert!(main.events.is_empty() && unfocused.events.is_empty());
    // The window with the keyboard gets it, once.
    let mut focused = input(mix(), true);
    others.raw_input(&ctx, &mut focused);
    assert_eq!(focused.events, vec![egui::Event::Copy]);
    let mut again = input(mix(), true);
    others.raw_input(&ctx, &mut again);
    assert!(again.events.is_empty());
}

#[test]
fn paste_in_the_mix_window_inserts_the_pasteboard_text() {
    let ctx = egui::Context::default();
    let others = others();
    route_keys(&others, &ctx, &mut input(egui::ViewportId::ROOT, false), vec![PASTE]);
    let mut focused = input(mix(), true);
    others.raw_input(&ctx, &mut focused);
    assert_eq!(focused.events, vec![egui::Event::Paste("pasted".to_owned())]);
}

#[test]
fn paste_in_the_mix_window_is_cleaned_like_the_main_windows() {
    let ctx = egui::Context::default();
    let paste = |paste_text: fn() -> Option<String>| {
        let others = OtherViewports { waiting: Mutex::default(), paste_text };
        route_keys(&others, &ctx, &mut input(egui::ViewportId::ROOT, false), vec![PASTE]);
        let mut focused = input(mix(), true);
        others.raw_input(&ctx, &mut focused);
        focused.events
    };
    assert_eq!(paste(|| Some("a\r\nb".to_owned())), vec![egui::Event::Paste("a\nb".to_owned())]);
    assert!(paste(|| Some(String::new())).is_empty());
    assert!(paste(|| None).is_empty());
}

#[test]
fn key_equivalents_no_window_took_in_time_are_dropped() {
    let ctx = egui::Context::default();
    let others = others();
    let long_ago = Instant::now().checked_sub(KEY_WAIT * 2).unwrap();
    others.waiting.lock().unwrap().push((long_ago, COPY.0, COPY.1));
    let mut focused = input(mix(), true);
    others.raw_input(&ctx, &mut focused);
    assert!(focused.events.is_empty());
    assert!(others.waiting.lock().unwrap().is_empty());
}

#[test]
fn key_equivalents_go_to_the_main_window_when_it_has_the_keyboard() {
    let ctx = egui::Context::default();
    let others = others();
    // A key still waiting from before is dropped once the main window has the keyboard.
    route_keys(&others, &ctx, &mut input(egui::ViewportId::ROOT, false), vec![PASTE]);
    let mut main = input(egui::ViewportId::ROOT, true);
    route_keys(&others, &ctx, &mut main, vec![COPY]);
    assert_eq!(main.events, vec![egui::Event::Copy]);
    let mut focused = input(mix(), true);
    others.raw_input(&ctx, &mut focused);
    assert!(focused.events.is_empty());
}
