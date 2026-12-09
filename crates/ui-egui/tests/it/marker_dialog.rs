//! Adding a memory location from the window opens its dialog first; double-clicking a ruler
//! marker opens the same dialog to edit it (#186, #1258).

use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, epaint::ClippedShape, pos2, vec2};
use serde_json::json;
use soundcraft_ui_egui::dialogs::Dialog;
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
        engine.execute("markers.add", &json!({"name": "Verse", "at": 96_000})).unwrap();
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

    fn key(&mut self, key: Key) {
        self.frame(vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }]);
        self.frames(2);
    }

    /// The flag of the ruler marker named `name` (its label starts 8pt to the right).
    fn flag(&self, name: &str) -> Pos2 {
        self.shapes
            .iter()
            .find_map(|c| match &c.shape {
                Shape::Text(t) if t.galley.text() == name => Some(pos2(t.pos.x - 8.0, t.galley.rect.translate(t.pos.to_vec2()).center().y)),
                _ => None,
            })
            .expect("marker not on the ruler")
    }

    fn double_click(&mut self, at: Pos2) {
        for pressed in [true, false, true, false] {
            self.frame(vec![
                Event::PointerMoved(at),
                Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE },
            ]);
        }
        self.frames(2);
    }

    fn names(&self) -> Vec<String> {
        self.app.engine.session().markers.iter().map(|m| m.name.clone()).collect()
    }
}

#[test]
fn double_clicking_a_ruler_marker_edits_it() {
    let mut r = Rig::new();
    let flag = r.flag("Verse");
    r.double_click(flag);
    assert_eq!(r.app.dialogs.open_name(), Some("edit_memory_location"));
    // The name starts focused and selected, so typing replaces it.
    r.frame(vec![Event::Text("Chorus".into())]);
    r.key(Key::Enter);
    assert_eq!(r.app.dialogs.open_name(), None);
    assert_eq!(r.names(), vec!["Chorus".to_string()]);
}

#[test]
fn cancelling_a_new_location_from_the_ruler_adds_nothing() {
    let mut r = Rig::new();
    let flag = r.flag("Verse");
    r.double_click(flag + vec2(200.0, 0.0));
    assert_eq!(r.app.dialogs.open_name(), Some("new_memory_location"));
    assert_eq!(r.names().len(), 1, "nothing is added while the dialog is open");
    r.key(Key::Escape);
    assert_eq!(r.app.dialogs.open_name(), None);
    assert_eq!(r.names().len(), 1);
}

#[test]
fn ok_adds_one_location_with_the_entered_fields_as_one_undo_step() {
    let mut r = Rig::new();
    let flag = r.flag("Verse");
    r.double_click(flag + vec2(200.0, 0.0));
    r.frame(vec![Event::Text("Bridge".into())]);
    let Some(Dialog::MemoryLocation(d)) = &mut r.app.dialogs.open else { panic!("no memory-location dialog") };
    d.comments = "louder".into();
    d.color = Some(soundcraft_ui_egui::dialogs::memory_location::SWATCHES[2].1);
    r.key(Key::Enter);
    let s = r.app.engine.session();
    let verse = s.markers.iter().find(|m| m.name == "Verse").expect("Verse").clone();
    let bridge = s.markers.iter().find(|m| m.name == "Bridge").expect("Bridge is added on OK").clone();
    assert_eq!(s.markers.len(), 2);
    assert!(bridge.start > verse.start, "it is where the ruler was double-clicked, right of Verse");
    assert_eq!(bridge.comments, "louder");
    assert!(bridge.color.is_some());
    assert_ne!(bridge.number, verse.number);
    r.app.engine.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(r.names(), vec!["Verse".to_string()], "one undo takes the whole new location away");
}

#[test]
fn the_add_marker_shortcut_opens_the_dialog_but_a_programmatic_add_does_not() {
    let mut r = Rig::new();
    assert!(soundcraft_ui_egui::menus::invoke_shortcut_dialog(&mut r.app, "markers.add"));
    assert_eq!(r.app.dialogs.open_name(), Some("new_memory_location"));
    assert_eq!(r.names().len(), 1);
    r.app.dialogs.open = None;
    r.app.run("markers.add", json!({"name": "Direct"})).unwrap();
    assert_eq!(r.app.dialogs.open_name(), None);
    assert_eq!(r.names().len(), 2);
}

#[test]
fn a_number_already_in_use_keeps_ok_from_adding() {
    let mut r = Rig::new();
    let taken = r.app.engine.session().markers[0].number;
    r.app.dialogs.open_new_marker(&r.app.engine, soundcraft_model::MarkerKind::Marker, Some(10), 1);
    r.frames(2);
    let Some(Dialog::MemoryLocation(d)) = &mut r.app.dialogs.open else { panic!("no memory-location dialog") };
    d.number = taken;
    r.key(Key::Enter);
    assert_eq!(r.names().len(), 1, "the duplicate number is not added");
    assert_eq!(r.app.dialogs.open_name(), Some("new_memory_location"), "the dialog stays open to fix it");
}
