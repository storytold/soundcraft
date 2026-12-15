//! Dragging an insert moves it to the slot it's dropped on, on the same or another track; Alt
//! (Option) at the drop copies it (#638, #2000). A hosted plugin's settings go with it.

use egui::{DragAndDrop, Event, Key, Modifiers, Rect};
use egui_kittest::{
    Harness,
    kittest::Queryable,
};
use serde_json::json;
use soundcraft_model::Insert;
use soundcraft_ui_egui::{InsertDrag, MainWindow, Services, SoundApp};

/// Vox has a compressor on A, Gtr another one on B with different settings.
fn mix() -> Harness<'static, SoundApp> {
    let mut e = soundcraft_engine::Engine::default();
    e.execute("track.new", &json!({"count": 1, "name": "Vox", "format": "mono"})).unwrap();
    e.execute("track.new", &json!({"count": 1, "name": "Gtr", "format": "mono"})).unwrap();
    e.execute("mix.insert", &json!({"track": "Vox", "slot": "a", "plugin": "compressor", "params": {"threshold": -30.0}})).unwrap();
    e.execute("mix.insert", &json!({"track": "Gtr", "slot": "b", "plugin": "compressor", "params": {"threshold": -10.0, "ratio": 2.0}})).unwrap();
    let mut app = SoundApp::new(e, None, Services::default());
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

fn insert(h: &Harness<'_, SoundApp>, track: &str, slot: usize) -> Option<Insert> {
    h.state().engine.session().track_by_name(track).and_then(|t| t.mixer.inserts[slot].clone())
}

/// Insert `letter`'s slot on `track`'s strip.
fn slot(h: &Harness<'_, SoundApp>, letter: char, track: &str) -> Rect {
    h.get_by_label(&format!("Insert {letter} for {track}")).rect()
}

/// Presses on `from` and moves onto `to` over a few frames, without releasing.
fn drag(h: &mut Harness<'_, SoundApp>, from: Rect, to: Rect) {
    h.hover_at(from.center());
    h.step();
    h.drag_at(from.center());
    h.step();
    for k in 1..=4 {
        h.hover_at(from.center().lerp(to.center(), k as f32 / 4.0));
        h.step();
    }
    assert!(DragAndDrop::has_payload_of_type::<InsertDrag>(&h.ctx), "the insert is being dragged");
}

fn drop(h: &mut Harness<'_, SoundApp>, at: Rect) {
    h.drop_at(at.center());
    h.run_steps(2);
}

#[test]
fn dragging_an_insert_moves_it_to_another_tracks_slot_in_one_undo_step() {
    let mut h = mix();
    let (a, b) = (insert(&h, "Vox", 0), insert(&h, "Gtr", 1));
    let (from, to) = (slot(&h, 'A', "Vox"), slot(&h, 'B', "Gtr"));
    drag(&mut h, from, to);
    drop(&mut h, to);
    assert_eq!(insert(&h, "Vox", 0), None);
    assert_eq!(insert(&h, "Gtr", 1), a, "the dragged compressor replaces Gtr's");

    h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
    assert_eq!((insert(&h, "Vox", 0), insert(&h, "Gtr", 1)), (a, b));
}

#[test]
fn dragging_an_insert_moves_it_within_its_track() {
    let mut h = mix();
    let a = insert(&h, "Vox", 0);
    let (from, to) = (slot(&h, 'A', "Vox"), slot(&h, 'D', "Vox"));
    drag(&mut h, from, to);
    drop(&mut h, to);
    assert_eq!((insert(&h, "Vox", 0), insert(&h, "Vox", 3)), (None, a));
}

#[test]
fn alt_dragging_an_insert_copies_it() {
    let mut h = mix();
    let a = insert(&h, "Vox", 0);
    let (from, to) = (slot(&h, 'A', "Vox"), slot(&h, 'B', "Gtr"));
    drag(&mut h, from, to);
    h.event(Event::ModifiersChanged(Modifiers::ALT));
    drop(&mut h, to);
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    assert_eq!(insert(&h, "Vox", 0), a, "the original stays");
    assert_eq!(insert(&h, "Gtr", 1), a);
}

#[test]
fn escape_cancels_a_drag() {
    let mut h = mix();
    let (a, b) = (insert(&h, "Vox", 0), insert(&h, "Gtr", 1));
    let (from, to) = (slot(&h, 'A', "Vox"), slot(&h, 'B', "Gtr"));
    drag(&mut h, from, to);
    h.key_press(Key::Escape);
    h.step();
    assert!(!DragAndDrop::has_any_payload(&h.ctx));
    drop(&mut h, to);
    assert_eq!((insert(&h, "Vox", 0), insert(&h, "Gtr", 1)), (a, b));
}

#[test]
fn a_click_still_opens_the_insert() {
    let mut h = mix();
    let a = insert(&h, "Vox", 0);
    let here = slot(&h, 'A', "Vox");
    h.hover_at(here.center());
    h.step();
    h.drag_at(here.center());
    h.step();
    drop(&mut h, here);
    let vox = h.state().engine.session().track_by_name("Vox").unwrap().id;
    assert!(h.state().ui.plugin_windows.contains(&(vox, 0)));
    assert_eq!(insert(&h, "Vox", 0), a);
}
