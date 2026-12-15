//! Dragging a send by its letter to another send slot moves it, on its track or another; Alt
//! (Option) at the drop copies it; a drop that would loop is refused and says why (#2000).

use egui::{DragAndDrop, Event, Modifiers, Rect};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_model::{ChannelFormat, Route, SendSlot, Session, TrackKind};
use soundcraft_ui_egui::{MainWindow, SendDrag, Services, SoundApp};

/// Vox sends to the Verb bus (read by the Verb aux) at -6 dB, panned left, pre-fader and muted.
fn mix() -> Harness<'static, SoundApp> {
    let mut s = Session::default();
    let vox = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Gtr"));
    let verb = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Verb"));
    let bus = s.add_bus("Verb", ChannelFormat::Stereo);
    s.track_mut(verb).unwrap().mixer.input = Route::Bus(bus);
    s.track_mut(vox).unwrap().mixer.sends[0] =
        Some(SendSlot { level_db: -6.0, pan: -0.5, pre_fader: true, mute: true, ..SendSlot::new(Route::Bus(bus)) });
    let mut app = SoundApp::new(soundcraft_engine::Engine::new(s), None, Services::default());
    app.ui.window = MainWindow::Mix;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(egui::vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

fn send(h: &Harness<'_, SoundApp>, track: &str, slot: usize) -> Option<SendSlot> {
    h.state().engine.session().track_by_name(track).and_then(|t| t.mixer.sends[slot].clone())
}

/// The letter of send `letter` on `track`'s strip: a used send's drag handle.
fn slot(h: &Harness<'_, SoundApp>, letter: char, track: &str) -> Rect {
    h.get_by_label(&format!("{}, Send {letter} for {track}", letter.to_ascii_lowercase())).rect()
}

fn drag_and_drop(h: &mut Harness<'_, SoundApp>, from: Rect, to: Rect, alt: bool) {
    h.hover_at(from.center());
    h.step();
    h.drag_at(from.center());
    h.step();
    for k in 1..=4 {
        h.hover_at(from.center().lerp(to.center(), k as f32 / 4.0));
        h.step();
    }
    assert!(DragAndDrop::has_payload_of_type::<SendDrag>(&h.ctx), "the send is being dragged");
    if alt {
        h.event(Event::ModifiersChanged(Modifiers::ALT));
    }
    h.drop_at(to.center());
    h.run_steps(2);
    h.event(Event::ModifiersChanged(Modifiers::NONE));
}

#[test]
fn dragging_a_send_moves_it_to_another_track_in_one_undo_step() {
    let mut h = mix();
    let a = send(&h, "Vox", 0);
    let (from, to) = (slot(&h, 'A', "Vox"), slot(&h, 'C', "Gtr"));
    drag_and_drop(&mut h, from, to, false);
    assert_eq!((send(&h, "Vox", 0), send(&h, "Gtr", 2)), (None, a.clone()), "bus, level, pan, pre/post and mute go with it");
    h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
    assert_eq!((send(&h, "Vox", 0), send(&h, "Gtr", 2)), (a, None));
}

#[test]
fn alt_dragging_a_send_copies_it() {
    let mut h = mix();
    let a = send(&h, "Vox", 0);
    let (from, to) = (slot(&h, 'A', "Vox"), slot(&h, 'B', "Vox"));
    drag_and_drop(&mut h, from, to, true);
    assert_eq!((send(&h, "Vox", 0), send(&h, "Vox", 1)), (a.clone(), a));
}

#[test]
fn a_drop_that_would_loop_is_refused_and_says_why() {
    let mut h = mix();
    let a = send(&h, "Vox", 0);
    let (from, to) = (slot(&h, 'A', "Vox"), slot(&h, 'A', "Verb"));
    drag_and_drop(&mut h, from, to, false);
    assert_eq!((send(&h, "Vox", 0), send(&h, "Verb", 0)), (a, None), "nothing moves");
    assert!(h.state().ui.status.contains("back into itself"), "the status line says why: {}", h.state().ui.status);
    // The Mix window has no status line: a notice under the slot says why, and is announced.
    h.run_steps(2);
    let notice = h.get_by_label_contains("back into itself");
    assert_eq!(notice.accesskit_node().role(), egui::accesskit::Role::Alert);
    assert!(notice.rect().top() >= to.bottom(), "the notice is under the slot");
    let empty = slot(&h, 'E', "Gtr");
    h.drag_at(empty.center());
    h.step();
    h.drop_at(empty.center());
    h.run_steps(2);
    assert!(h.query_by_label_contains("back into itself").is_none(), "a click takes it away");
}

/// The send's menu moves and copies it too, so nothing needs a drag.
#[test]
fn the_send_menu_moves_and_copies_without_a_drag() {
    let mut h = mix();
    let a = send(&h, "Vox", 0);
    for (item, slot) in [("Copy to", 'C'), ("Move to", 'B')] {
        h.get_by_label("Verb, Send A level for Vox").click_secondary();
        h.run_steps(3);
        let menu = h.get_by_label(item).rect();
        h.get_by_label(item).hover();
        h.run_steps(3);
        // The submenu's Gtr opens to the right of the item, apart from the strip's own Gtr.
        h.query_all_by_label("Gtr").find(|n| n.rect().left() >= menu.right() - 1.0).expect("Gtr in the menu").hover();
        h.run_steps(3);
        h.query_all_by_label(&format!("Send {slot}")).find(|n| n.rect().left() >= menu.right() - 1.0).expect("the slot in the menu").click();
        h.run_steps(3);
        assert!(h.query_by_label(item).is_none(), "{item} closes the menu");
    }
    assert_eq!((send(&h, "Gtr", 2), send(&h, "Gtr", 1)), (a.clone(), a));
    assert_eq!(send(&h, "Vox", 0), None, "Move to empties the slot it came from");
}
