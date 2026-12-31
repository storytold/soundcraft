//! The toolbar's tempo can be dragged or typed (#189).

use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, epaint::ClippedShape, vec2};
use serde_json::json;
use soundcraft_time::BarBeat;
use soundcraft_ui_egui::{Services, SoundApp};

struct Rig {
    ctx: egui::Context,
    app: SoundApp,
    shapes: Vec<ClippedShape>,
}

impl Rig {
    fn new() -> Rig {
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({})).unwrap();
        let mut r = Rig { ctx: egui::Context::default(), app: SoundApp::new(engine, None, Services::default()), shapes: Vec::new() };
        soundcraft_ui_egui::framework::install_headless(&r.ctx);
        r.frames(4);
        r
    }

    fn frame(&mut self, events: Vec<Event>) {
        let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))), events, ..Default::default() };
        let mut out = self.ctx.run_ui(raw, |ui| {
            self.app.logic(ui.ctx());
            self.app.ui(ui);
        });
        out.textures_delta.clear();
        self.shapes = out.shapes;
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame(vec![]);
        }
    }

    fn bpm(&self, tick: i64) -> f64 {
        self.app.engine.session().tempo.tempo_at_tick(tick)
    }

    /// Centre of the toolbar's tempo, which shows `bpm`.
    fn field(&self, bpm: f64) -> Pos2 {
        self.drawn(&format!("{bpm:.4}")).expect("tempo not in the toolbar")
    }

    /// Centre of `text` where the last frame drew it.
    fn drawn(&self, text: &str) -> Option<Pos2> {
        self.shapes.iter().find_map(|c| match &c.shape {
            Shape::Text(t) if t.galley.text() == text => Some(t.galley.rect.translate(t.pos.to_vec2()).center()),
            _ => None,
        })
    }

    /// Centre of the Count Off key, whose word is also the label of the count-off's length above it.
    fn count_key(&self) -> Option<Pos2> {
        self.shapes.iter().rev().find_map(|c| match &c.shape {
            Shape::Text(t) if t.galley.text() == "Count" => Some(t.galley.rect.translate(t.pos.to_vec2()).center()),
            _ => None,
        })
    }

    fn button(&mut self, at: Pos2, pressed: bool) {
        self.frame(vec![
            Event::PointerMoved(at),
            Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE },
        ]);
    }

    /// Drags up from `at` by thirty points.
    fn drag_up(&mut self, at: Pos2) {
        self.button(at, true);
        for k in 1..=5 {
            self.frame(vec![Event::PointerMoved(at - vec2(0.0, 6.0 * k as f32))]);
        }
        self.button(at - vec2(0.0, 30.0), false);
        self.frames(2);
    }

    fn type_into(&mut self, at: Pos2, text: &str) {
        self.button(at, true);
        self.button(at, false);
        self.frames(2);
        self.frame(vec![Event::Text(text.into())]);
        self.frame(vec![Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }]);
        self.frames(2);
    }
}

#[test]
fn dragging_the_toolbar_tempo_changes_it_in_one_undo_step() {
    let mut r = Rig::new();
    let at = r.field(120.0);
    r.button(at, true);
    for k in 1..=10 {
        r.frame(vec![Event::PointerMoved(at - vec2(0.0, 6.0 * k as f32))]);
    }
    r.button(at - vec2(0.0, 60.0), false);
    assert!(r.bpm(0) > 123.0 && r.bpm(0) < 127.0, "bpm {}", r.bpm(0));
    r.app.run("edit.undo", json!({})).unwrap();
    assert_eq!(r.bpm(0), 120.0);
}

#[test]
fn clicking_the_toolbar_tempo_lets_you_type_it() {
    let mut r = Rig::new();
    let at = r.field(120.0);
    r.type_into(at, "98.5");
    assert_eq!(r.bpm(0), 98.5);
}

#[test]
fn a_tempo_typed_in_the_toolbar_is_one_undo_step_also_with_digits_selected_with_the_mouse() {
    let mut r = Rig::new();
    let at = r.field(120.0);
    // A click opens the field, with its text selected.
    r.button(at, true);
    r.button(at, false);
    r.frames(2);
    r.frame(vec![Event::Text("96".into())]);
    assert_eq!(r.bpm(0), 96.0);
    r.button(at + vec2(30.0, 0.0), true);
    for k in 1..=5 {
        r.frame(vec![Event::PointerMoved(at + vec2(30.0 - 12.0 * k as f32, 0.0))]);
    }
    r.button(at - vec2(30.0, 0.0), false);
    r.frames(2);
    r.frame(vec![Event::Text("88".into())]);
    r.frame(vec![Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }]);
    r.frames(2);
    assert_eq!(r.bpm(0), 88.0, "the text that was selected is replaced");
    r.app.run("edit.undo", json!({})).unwrap();
    assert_eq!(r.bpm(0), 120.0);
}

/// A drag in the toolbar leaves a field that is typed in elsewhere open.
#[test]
fn each_drag_of_the_toolbar_tempo_is_an_undo_step_while_the_clip_filter_is_open() {
    let mut r = Rig::new();
    let filter = r.drawn("🔍 Find clips").expect("the clip list's filter");
    r.button(filter, true);
    r.button(filter, false);
    r.frames(2);
    let open = r.ctx.memory(|m| m.focused());
    assert!(open.is_some(), "the filter is open");
    let mut tempos = Vec::new();
    for _ in 0..2 {
        let at = r.field(r.bpm(0));
        r.drag_up(at);
        tempos.push(r.bpm(0));
    }
    assert!(tempos[0] > 120.0 && tempos[1] > tempos[0], "{tempos:?}");
    assert_eq!(r.ctx.memory(|m| m.focused()), open, "the filter is still open");
    r.app.run("edit.undo", json!({})).unwrap();
    assert_eq!(r.bpm(0), tempos[0]);
}

/// An automation pass and what is dragged during it are one undo step.
#[test]
fn the_toolbar_tempo_dragged_during_an_automation_pass_joins_its_undo_step() {
    let mut r = Rig::new();
    let track = r.app.engine.session().tracks[0].id.0;
    r.app.run("mix.automation_mode", json!({"tracks": [track], "mode": "write"})).unwrap();
    let steps = r.app.engine.undo_history().len();
    r.app.run("transport.play", json!({})).unwrap();
    r.frames(5);
    assert_eq!(r.app.engine.undo_history().len(), steps + 1, "the pass writes automation");
    let at = r.field(120.0);
    r.drag_up(at);
    assert!(r.bpm(0) > 120.0, "bpm {}", r.bpm(0));
    r.frames(5);
    r.app.run("transport.stop", json!({})).unwrap();
    r.frames(2);
    assert_eq!(r.app.engine.undo_history().len(), steps + 1);
}

#[test]
fn the_toolbar_tempo_edits_the_tempo_change_in_effect_at_the_playhead() {
    let mut r = Rig::new();
    let bar5 = r.app.engine.session().tempo.tick_at_bar_beat(BarBeat { bar: 5, beat: 1, tick: 0 });
    let at = r.app.engine.session().tempo.tick_to_samples(bar5, r.app.engine.session().sample_rate);
    r.app.run("event.tempo", json!({"bpm": 140.0, "at": at})).unwrap();
    r.app.run("transport.locate", json!({"at": at + 48_000})).unwrap();
    r.frames(2);
    let field = r.field(140.0);
    r.type_into(field, "150");
    assert_eq!((r.bpm(0), r.bpm(bar5), r.app.engine.session().tempo.tempos().len()), (120.0, 150.0, 2));
}

/// A click that just misses a small key still presses it.
#[test]
fn a_click_just_beside_a_toolbar_key_still_presses_it() {
    let mut r = Rig::new();
    let countoff = |r: &Rig| r.app.engine.session().edit.countoff;
    let at = r.count_key().expect("the Count Off key");
    let before = countoff(&r);
    r.button(at, true);
    r.button(at, false);
    r.frames(2);
    assert_eq!(countoff(&r), !before, "a click on the key toggles Count Off");
    // The key is 14 pt high and its label is centred, so this is 2 pt above its top edge.
    let near = at - vec2(0.0, 9.0);
    r.button(near, true);
    r.button(near, false);
    r.frames(2);
    assert_eq!(countoff(&r), before, "a click just above the key toggles it too");
}

/// Tab onto Count Off draws only the focus ring around its 39x14 face, not a second ring around its enlarged hit area.
#[test]
fn tab_reaches_count_off_with_only_its_face_focus_ring() {
    let mut r = Rig::new();
    let at = r.count_key().expect("the Count Off key");
    let rings = |r: &Rig| {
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
    let before = rings(&r);
    let tab = Event::Key { key: Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    let focused_on_co = |r: &Rig| r.ctx.memory(|m| m.focused()).and_then(|id| r.ctx.read_response(id)).is_some_and(|resp| resp.rect.contains(at));
    for _ in 0..300 {
        if focused_on_co(&r) {
            break;
        }
        r.frame(vec![tab.clone()]);
        r.frame(vec![]);
    }
    assert!(focused_on_co(&r), "Tab never reached Count Off");
    let after: Vec<Rect> = rings(&r).into_iter().filter(|rect| !before.contains(rect)).collect();
    // The two strokes of `show_focus`: along the face's edge, and one point inside it.
    assert_eq!(after.len(), 2, "the focused Count Off key shows exactly one focus ring of two strokes: {after:?}");
    let (outer, inner) = (after[0], after[1]);
    assert!(outer.width() <= 39.5 && outer.height() <= 14.5, "stray focus ring outside Count Off face: {after:?}");
    assert!(outer.contains_rect(inner), "the inner stroke lies inside the outer one: {after:?}");
    assert!(
        (outer.width() - inner.width() - 2.0).abs() < 0.01 && (outer.height() - inner.height() - 2.0).abs() < 0.01,
        "the inner stroke is one point inside the outer one: {after:?}"
    );
}

/// Tap sits just below the tempo: a press between them is no beat, so one tap after it sets no tempo.
#[test]
fn a_press_just_above_tap_is_not_a_tap() {
    let mut r = Rig::new();
    let tap = r.drawn("Tap").expect("the Tap key");
    // Tap is 14 pt high and its label is centred, so this is 2 pt above its top edge.
    for at in [tap - vec2(0.0, 9.0), tap] {
        r.button(at, true);
        r.button(at, false);
        r.frames(20);
    }
    assert_eq!(r.bpm(0), 120.0);
}
