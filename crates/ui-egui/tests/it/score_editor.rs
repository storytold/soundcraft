//! The Score Editor: notes chosen, written, moved and removed on the engraved page, with the mouse and the keyboard.

use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::{Value, json};
use soundcraft_model::ClipContent;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

fn harness() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let track = app.run("track.new", json!({"name": "Keys", "kind": "instrument"})).unwrap()["tracks"][0].clone();
    for (k, pitch) in [72, 74, 76, 77].into_iter().enumerate() {
        app.run("score.note_add", json!({"track": track, "pitch": pitch, "at_ticks": k * 960, "length_ticks": 960})).unwrap();
    }
    app.run("event.add_key_change", json!({"key": "C major", "at": 0})).unwrap();
    app.run("edit.select", json!({"tracks": [track]})).unwrap();
    app.run("window.score", json!({"value": true})).unwrap();
    app.ui.window = MainWindow::Edit;
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1500.0, 1000.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    settle(&mut h);
    h
}

/// Lets the engraver's thread finish.
fn settle(h: &mut Harness<'_, SoundApp>) {
    for _ in 0..400 {
        h.run_steps(2);
        if h.state().score_places().is_some() {
            h.run_steps(3);
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the page never came");
}

fn notes(h: &Harness<'_, SoundApp>) -> Vec<(u8, i64, i64)> {
    let s = h.state().engine.session();
    let clips = s.tracks[0].clips().iter().filter_map(|c| match &c.content {
        ClipContent::Midi { sequence } => Some((s.tempo.samples_to_ticks(c.start, s.sample_rate), sequence)),
        _ => None,
    });
    let mut all: Vec<_> = clips.flat_map(|(at, q)| q.notes.iter().map(move |n| (n.pitch, at + n.start, n.length))).collect();
    all.sort_by_key(|n| (n.1, n.0));
    all
}

/// Where the head of the `n`th note is on the screen, and how far apart two lines are.
fn head(h: &Harness<'_, SoundApp>, n: usize) -> (Pos2, f32) {
    let (heads, line) = h.state().score_places().unwrap();
    (heads[n], line)
}

fn button(h: &mut Harness<'_, SoundApp>, pos: Pos2, pressed: bool) {
    h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

fn click(h: &mut Harness<'_, SoundApp>, pos: Pos2) {
    h.hover_at(pos);
    h.run_steps(1);
    button(h, pos, true);
    button(h, pos, false);
    settle(h);
}

fn drag(h: &mut Harness<'_, SoundApp>, from: Pos2, to: Pos2) {
    h.hover_at(from);
    h.run_steps(1);
    button(h, from, true);
    for k in 1..=6 {
        h.hover_at(from + (to - from) * k as f32 / 6.0);
        h.run_steps(1);
    }
    button(h, to, false);
    settle(h);
}

fn key(h: &mut Harness<'_, SoundApp>, key: Key, modifiers: Modifiers) {
    h.event(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
    h.run_steps(1);
    h.event(Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers });
    settle(h);
}

#[test]
fn a_note_is_chosen_moved_and_removed() {
    let mut h = harness();
    let (at, line) = head(&h, 1);
    click(&mut h, at);
    key(&mut h, Key::ArrowUp, Modifiers::NONE);
    assert_eq!(notes(&h)[1].0, 75, "a semitone");
    key(&mut h, Key::ArrowDown, Modifiers::SHIFT);
    assert_eq!(notes(&h)[1].0, 74, "a letter: it was E flat");
    key(&mut h, Key::Num4, Modifiers::NONE);
    assert_eq!(notes(&h)[1], (74, 960, 480), "an eighth");
    let (at, _) = head(&h, 1);
    drag(&mut h, at, at - vec2(0.0, line));
    assert_eq!(notes(&h)[1], (77, 960, 480), "from line to line");
    key(&mut h, Key::Delete, Modifiers::NONE);
    assert_eq!(notes(&h).iter().map(|n| n.0).collect::<Vec<_>>(), [72, 76, 77]);
    assert!(h.state_mut().engine.undo());
    assert_eq!(notes(&h).len(), 4);
}

#[test]
fn notes_are_written_with_the_pencil_and_the_letters() {
    let mut h = harness();
    key(&mut h, Key::N, Modifiers::NONE);
    key(&mut h, Key::Num2, Modifiers::NONE);
    let (at, line) = head(&h, 0);
    click(&mut h, at + vec2(0.0, line));
    assert_eq!(notes(&h)[0], (69, 0, 1920), "a third lower, a half note");
    // From there on: B is nearer than the one above.
    key(&mut h, Key::B, Modifiers::NONE);
    assert!(notes(&h).contains(&(71, 1920, 1920)));
    key(&mut h, Key::Escape, Modifiers::NONE);
    key(&mut h, Key::C, Modifiers::NONE);
    assert_eq!(notes(&h).len(), 6, "a letter writes nothing without the pencil");
}

#[test]
fn a_box_chooses_and_the_eraser_removes() {
    let mut h = harness();
    let ((a, line), (b, _)) = (head(&h, 0), head(&h, 3));
    drag(&mut h, a - vec2(line, line * 6.0), b + vec2(line, line * 6.0));
    key(&mut h, Key::ArrowUp, Modifiers::COMMAND);
    assert_eq!(notes(&h).iter().map(|n| n.0).collect::<Vec<_>>(), [84, 86, 88, 89]);
    let eraser = h.get_by_role_and_label(Role::Button, "Remove notes").rect().center();
    click(&mut h, eraser);
    let (at, _) = head(&h, 2);
    click(&mut h, at);
    assert_eq!(notes(&h).iter().map(|n| n.0).collect::<Vec<_>>(), [84, 86, 89]);
}

#[test]
fn without_notes_it_says_what_to_do() {
    let mut h = harness();
    h.state_mut().run("edit.select", json!({"tracks": [], "clips": []})).unwrap();
    settle(&mut h);
    assert!(head(&h, 3).0.x > head(&h, 0).0.x, "with no track chosen it shows them all");
    let track = h.state().engine.session().tracks[0].id.0;
    h.state_mut().run("track.delete", json!({"tracks": [track]})).unwrap();
    h.run_steps(5);
    assert!(h.query_by_label("Select a MIDI clip or MIDI track.").is_some());
    let shut: Value = h.state_mut().run("window.score", json!({})).unwrap();
    assert_eq!(shut["value"], false);
}
