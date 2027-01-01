//! The toolbar's Tap key sets the tempo from the clicks (#1483).

use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, epaint::ClippedShape, vec2};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

struct Rig {
    ctx: egui::Context,
    app: SoundApp,
    shapes: Vec<ClippedShape>,
    time: f64,
}

impl Rig {
    fn new() -> Rig {
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({})).unwrap();
        let mut r = Rig { ctx: egui::Context::default(), app: SoundApp::new(engine, None, Services::default()), shapes: Vec::new(), time: 0.0 };
        soundcraft_ui_egui::framework::install_headless(&r.ctx);
        r.frame(vec![]);
        r.frame(vec![]);
        r
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.time += 0.05;
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let mut out = self.ctx.run_ui(raw, |ui| {
            self.app.logic(ui.ctx());
            self.app.ui(ui);
        });
        out.textures_delta.clear();
        self.shapes = out.shapes;
    }

    fn bpm(&self) -> f64 {
        self.app.engine.session().tempo.tempo_at_tick(0)
    }

    fn tap_key(&self) -> Pos2 {
        self.shapes
            .iter()
            .find_map(|c| match &c.shape {
                Shape::Text(t) if t.galley.text() == "Tap" => Some(t.galley.rect.translate(t.pos.to_vec2()).center()),
                _ => None,
            })
            .expect("no Tap key in the toolbar")
    }

    /// One click, then idle frames so the taps come half a second apart (120 BPM).
    fn click(&mut self, at: Pos2) {
        for pressed in [true, false] {
            self.frame(vec![
                Event::PointerMoved(at),
                Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE },
            ]);
        }
        for _ in 0..8 {
            self.frame(vec![]);
        }
    }
}

#[test]
fn clicking_tap_sets_the_tempo_from_the_clicks_in_one_undo_step() {
    let mut r = Rig::new();
    r.app.run("event.tempo", json!({"bpm": 90.0})).unwrap();
    r.frame(vec![]);
    let at = r.tap_key();
    r.click(at);
    assert_eq!(r.bpm(), 90.0, "one tap alone must not change the tempo");
    for _ in 0..3 {
        r.click(at);
    }
    assert!((r.bpm() - 120.0).abs() < 1.0, "bpm {}", r.bpm());
    r.app.run("edit.undo", json!({})).unwrap();
    assert_eq!(r.bpm(), 90.0);
}

#[test]
fn a_tap_counts_when_the_button_goes_down_however_long_it_is_held() {
    let mut r = Rig::new();
    r.app.run("event.tempo", json!({"bpm": 90.0})).unwrap();
    r.frame(vec![]);
    let at = r.tap_key();
    let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    // A short click, then half a second (ten frames) later a press that is still held.
    r.frame(vec![Event::PointerMoved(at), button(true)]);
    r.frame(vec![button(false)]);
    for _ in 2..10 {
        r.frame(vec![]);
    }
    r.frame(vec![Event::PointerMoved(at), button(true)]);
    for _ in 0..6 {
        r.frame(vec![]);
    }
    assert!((r.bpm() - 120.0).abs() < 1.0, "the held press tapped before its release: bpm {}", r.bpm());
    r.frame(vec![button(false)]);
    assert!((r.bpm() - 120.0).abs() < 1.0, "and its release taps no more: bpm {}", r.bpm());
}

#[test]
fn a_click_pressed_and_released_in_one_frame_still_taps() {
    let mut r = Rig::new();
    r.app.run("event.tempo", json!({"bpm": 90.0})).unwrap();
    r.frame(vec![]);
    let at = r.tap_key();
    let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    for _ in 0..4 {
        r.frame(vec![Event::PointerMoved(at), button(true), button(false)]);
        for _ in 1..10 {
            r.frame(vec![]);
        }
    }
    assert!((r.bpm() - 120.0).abs() < 1.0, "bpm {}", r.bpm());
}

#[test]
fn tab_reaches_the_tap_key_and_its_focus_ring_shows() {
    let mut r = Rig::new();
    let at = r.tap_key();
    let focus_rects = |r: &Rig| {
        fn walk(shape: &Shape, at: Pos2, out: &mut Vec<Rect>) {
            match shape {
                Shape::Vec(shapes) => {
                    for s in shapes {
                        walk(s, at, out);
                    }
                }
                Shape::Rect(rect)
                    if rect.fill == egui::Color32::TRANSPARENT && rect.stroke.width > 0.0 && rect.rect.contains(at) && rect.rect.width() < 80.0 =>
                {
                    out.push(rect.rect);
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for c in &r.shapes {
            walk(&c.shape, at, &mut out);
        }
        out
    };
    assert!(focus_rects(&r).is_empty(), "no focus ring before the key has focus");
    let tab = Event::Key { key: egui::Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    let focused_on_tap = |r: &Rig| r.ctx.memory(|m| m.focused()).and_then(|id| r.ctx.read_response(id)).is_some_and(|resp| resp.rect.contains(at));
    for _ in 0..300 {
        if focused_on_tap(&r) {
            break;
        }
        r.frame(vec![tab.clone()]);
        r.frame(vec![]);
    }
    assert!(focused_on_tap(&r), "Tab never reached the Tap key");
    let rings = focus_rects(&r);
    // One ring of two strokes, on the 29x14 face and not around the larger area that takes a press.
    assert_eq!(rings.len(), 2, "expected only one focus ring on Tap, got {rings:?}");
    assert!(rings.iter().all(|ring| ring.width() <= 29.5 && ring.height() <= 14.5), "stray focus ring outside the Tap face: {rings:?}");
}

#[test]
fn enter_taps_even_as_the_mouse_button_goes_up_elsewhere() {
    let mut r = Rig::new();
    r.app.run("event.tempo", json!({"bpm": 90.0})).unwrap();
    r.frame(vec![]);
    let (tap, away) = (r.tap_key(), Pos2::new(1.0, 1.0));
    let button = |pressed| Event::PointerButton { pos: away, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    let key = |key, pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    let focused = |r: &Rig| r.ctx.memory(|m| m.focused()).filter(|id| r.ctx.read_response(*id).is_some_and(|resp| resp.rect.contains(tap)));
    for _ in 0..300 {
        if focused(&r).is_some() {
            break;
        }
        r.frame(vec![key(egui::Key::Tab, true)]);
        r.frame(vec![]);
    }
    let id = focused(&r).expect("Tab reaches the Tap key");
    r.frame(vec![key(egui::Key::Enter, true)]);
    r.frame(vec![key(egui::Key::Enter, false)]);
    r.frame(vec![Event::PointerMoved(away), button(true)]);
    r.ctx.memory_mut(|m| m.request_focus(id));
    for _ in 3..10 {
        r.frame(vec![]);
    }
    assert_eq!(r.bpm(), 90.0, "one tap so far");
    assert_eq!(focused(&r), Some(id), "the key still has focus");
    r.frame(vec![button(false), key(egui::Key::Enter, true)]);
    assert!((r.bpm() - 120.0).abs() < 1.0, "bpm {}", r.bpm());
}
