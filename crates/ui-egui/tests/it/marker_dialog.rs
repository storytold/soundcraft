//! Adding a memory location from the window opens its dialog first; double-clicking a ruler
//! marker opens the same dialog to edit it (#186, #1258).

use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, epaint::ClippedShape, pos2, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT as _, Queryable},
};
use serde_json::json;
use soundcraft_model::{MarkerKind, MemoryLocation};
use soundcraft_time::Range;
use soundcraft_ui_egui::dialogs::memory_location::SWATCHES;
use soundcraft_ui_egui::{Services, SoundApp};

/// An engine with one track and one marker, "Verse", at 96,000 samples.
fn engine() -> soundcraft_engine::Engine {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({})).unwrap();
    engine.execute("markers.add", &json!({"name": "Verse", "at": 96_000})).unwrap();
    engine
}

// ---- the Edit window's ruler, driven by raw pointer events ---------------------------------------

struct Rig {
    ctx: egui::Context,
    app: SoundApp,
    shapes: Vec<ClippedShape>,
}

impl Rig {
    fn new() -> Rig {
        let mut r = Rig { ctx: egui::Context::default(), app: SoundApp::new(engine(), None, Services::default()), shapes: Vec::new() };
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
fn double_clicking_the_empty_ruler_opens_a_new_location_there() {
    let mut r = Rig::new();
    let flag = r.flag("Verse");
    r.double_click(flag + vec2(200.0, 0.0));
    assert_eq!(r.app.dialogs.open_name(), Some("new_memory_location"));
    assert_eq!(r.names().len(), 1, "nothing is added while the dialog is open");
    r.frame(vec![Event::Text("Bridge".into())]);
    r.key(Key::Enter);
    let s = r.app.engine.session();
    let start = |name: &str| s.markers.iter().find(|m| m.name == name).map(|m| m.start);
    assert!(start("Bridge") > start("Verse"), "it is where the ruler was double-clicked, right of Verse");
}

/// #2894: in Grid mode a marker added on the ruler starts on the grid; in Slip mode, where it was clicked.
#[test]
fn double_clicking_the_empty_ruler_follows_the_edit_mode() {
    let start = |mode: &str| {
        let mut r = Rig::new();
        r.app.run("edit.mode", json!({"mode": mode})).unwrap();
        r.frames(2);
        let flag = r.flag("Verse");
        r.double_click(flag + vec2(203.0, 0.0));
        r.key(Key::Enter);
        let s = r.app.engine.session();
        assert_eq!(s.markers.len(), 2, "{mode}");
        let at = s.markers.iter().find(|m| m.name != "Verse").unwrap().start;
        (at, s.snap_to_grid(at))
    };
    let (slip, nearest) = start("slip");
    assert_ne!(slip, nearest, "this spot is between two grid lines");
    assert_eq!(start("grid").0, nearest);
}

// ---- going to a marker ---------------------------------------------------------------------------

/// Where the view starts, and whether `at` is in it.
fn view(r: &Rig, at: i64) -> (i64, bool) {
    let z = &r.app.engine.session().edit.zoom;
    let [x0, _, x1, _] = r.app.edit_layout.timeline;
    let end = z.scroll + (f64::from(x1 - x0) * z.samples_per_px) as i64;
    (z.scroll, (z.scroll..end).contains(&at))
}

/// #2892: a stopped recall shows where it went, and keeps the view when that is in it already.
#[test]
fn going_to_a_marker_out_of_view_scrolls_to_it() {
    let mut r = Rig::new();
    let far = 48_000 * 600;
    r.app.run("markers.add", json!({"name": "Outro", "at": far, "number": 9})).unwrap();
    r.app.run("view.zoom_set", json!({"samples_per_px": 100.0})).unwrap();
    r.app.run("view.scroll", json!({"to": 0})).unwrap();
    r.frames(2);
    assert!(!view(&r, far).1);
    r.app.run("markers.recall", json!({"number": 9})).unwrap();
    r.frames(2);
    let (scroll, shown) = view(&r, far);
    assert!(shown && scroll < far, "the view starts at {scroll}");
    r.app.run("view.scroll", json!({"to": far - 5_000})).unwrap();
    r.app.run("markers.recall", json!({"number": 9})).unwrap();
    assert_eq!(view(&r, far), (far - 5_000, true), "in view already, so nothing moves");

    // Next and Previous Marker, from their keys.
    let alt = |key| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::ALT };
    r.frame(vec![alt(Key::Comma)]);
    r.frames(2);
    assert_eq!(r.app.engine.session().edit.selection, Range::point(96_000));
    assert!(view(&r, 96_000).1);
    r.frame(vec![alt(Key::Period)]);
    r.frames(2);
    assert_eq!(r.app.engine.session().edit.selection, Range::point(far));
    assert!(view(&r, far).1);

    // Playing, the scrolling option decides what the view does.
    r.app.run("view.scroll", json!({"to": far - 5_000})).unwrap();
    r.app.engine.transport.playing = true;
    r.app.run("markers.recall", json!({"name": "Verse", "number": 1})).unwrap();
    assert_eq!(view(&r, far).0, far - 5_000);
}

/// A script can go to a marker, open another session and move the playhead before the next frame.
#[test]
fn a_marker_gone_to_does_not_scroll_the_session_opened_after_it() {
    let mut r = Rig::new();
    let far = 48_000 * 600;
    r.app.run("markers.add", json!({"name": "Outro", "at": far, "number": 9})).unwrap();
    r.app.run("markers.recall", json!({"number": 9})).unwrap();
    r.app.run("session.new", json!({"replace": true})).unwrap();
    r.app.run("view.zoom_set", json!({"samples_per_px": 100.0})).unwrap();
    r.app.run("view.scroll", json!({"to": 0})).unwrap();
    r.app.run("transport.locate", json!({"at": far})).unwrap();
    r.frames(2);
    assert_eq!(view(&r, far), (0, false));
}

// ---- the dialog's own widgets, driven through the accessibility tree -----------------------------

fn harness(app: SoundApp) -> Harness<'static, SoundApp> {
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    h
}

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.key_press(key);
    h.run_steps(2);
}

fn click(h: &mut Harness<'_, SoundApp>, role: Role, label: &str) {
    h.get_by_role_and_label(role, label).click();
    h.run_steps(2);
}

/// Gives the widget the keyboard focus, then presses Enter.
fn enter_on(h: &mut Harness<'_, SoundApp>, role: Role, label: &str) {
    h.get_by_role_and_label(role, label).focus();
    h.run_steps(2);
    press(h, Key::Enter);
}

/// Clicks an empty spot in the Edit window's timeline, which takes the keyboard focus there.
fn click_timeline(h: &mut Harness<'_, SoundApp>) {
    let [x0, y0, _, _] = h.state().edit_layout.timeline;
    let at = pos2(x0 + 40.0, y0 + 300.0);
    for pressed in [true, false] {
        h.event(Event::PointerMoved(at));
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
    h.run_steps(2);
}

/// Opens the new-location dialog with the add-marker key, from the timeline.
fn add_marker_key(h: &mut Harness<'_, SoundApp>) {
    click_timeline(h);
    press(h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), Some("new_memory_location"), "the add-marker key opens the dialog");
}

fn markers(h: &Harness<'_, SoundApp>) -> Vec<MemoryLocation> {
    h.state().engine.session().markers.clone()
}

fn named(h: &Harness<'_, SoundApp>, name: &str) -> MemoryLocation {
    markers(h).into_iter().find(|m| m.name == name).unwrap_or_else(|| panic!("no location named {name}"))
}

#[test]
fn the_add_marker_key_opens_the_dialog_from_the_timeline_but_not_from_a_text_field() {
    let mut h = harness(SoundApp::new(engine(), None, Services::default()));
    add_marker_key(&mut h);
    assert_eq!(markers(&h).len(), 1, "nothing is added before OK");
    assert!(h.get_by_role_and_label(Role::TextInput, "Name").is_focused(), "the dialog starts in Name, though the key that opened it was Enter");
    click(&mut h, Role::Button, "Cancel");
    // Enter in a text field of the window belongs to the field.
    h.get_all_by_role(Role::TextInput).next().expect("the window has a text field").focus();
    h.run_steps(2);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), None);
    assert_eq!(markers(&h).len(), 1);
}

#[test]
fn cancelling_by_button_or_escape_adds_nothing_to_undo() {
    for escape in [false, true] {
        let mut h = harness(SoundApp::new(engine(), None, Services::default()));
        add_marker_key(&mut h);
        if escape {
            press(&mut h, Key::Escape);
        } else {
            click(&mut h, Role::Button, "Cancel");
        }
        assert_eq!(h.state().dialogs.open_name(), None);
        assert_eq!(markers(&h).len(), 1);
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert!(markers(&h).is_empty(), "one undo takes the fixture's Verse away, so the cancel left no step");
        h.state_mut().run("edit.redo", json!({})).unwrap();
        assert_eq!(markers(&h).iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["Verse"]);
    }
}

#[test]
fn a_text_pasted_into_the_comments_of_a_new_location_ends_where_a_comment_does() {
    let mut h = harness(SoundApp::new(engine(), None, Services::default()));
    add_marker_key(&mut h);
    h.event(Event::Text("Bridge".into()));
    h.run_steps(1);
    h.get_by_role_and_label(Role::MultilineTextInput, "Comments").focus();
    h.run_steps(1);
    h.event(Event::Paste("é\n".repeat(3_000)));
    // The dialog reads the paste back in the second pass, after that pass has drawn the status line.
    h.run_steps(3);
    let full = "Comments can hold 4096 characters";
    assert!(h.query_by_role_and_label(Role::Status, full).is_some(), "a screen reader hears it");
    // The status line shows the same words, so clear it to leave only the dialog's own line.
    h.state_mut().ui.status.clear();
    h.run_steps(1);
    assert!(h.query_by_role_and_label(Role::Label, full).is_some(), "the dialog says the box is full");
    enter_on(&mut h, Role::Button, "OK");
    assert_eq!(h.state().dialogs.open_name(), None, "{}", h.state().ui.status);
    assert_eq!(named(&h, "Bridge").comments.chars().count(), soundcraft_model::MAX_COMMENT_CHARS);
}

/// The line stands over the Comments box, so it is in view however tall a pasted text makes the box (#4178).
#[test]
fn the_line_about_a_full_comments_box_is_in_view_after_a_long_paste() {
    let full = "Comments can hold 4096 characters";
    for line in ["Walking down the road, and we sang\n", "The band comes in late here and the singer holds the last note "] {
        let mut h = harness(SoundApp::new(engine(), None, Services::default()));
        add_marker_key(&mut h);
        h.get_by_role_and_label(Role::MultilineTextInput, "Comments").focus();
        h.run_steps(1);
        h.event(Event::Paste(line.repeat(3_000 / line.len())));
        h.run_steps(3);
        assert!(h.query_by_role_and_label(Role::Label, full).is_none(), "the box has room left");
        h.event(Event::Paste(line.repeat(50)));
        h.run_steps(5);
        h.state_mut().ui.status.clear();
        h.run_steps(1);
        let note = h.get_by_role_and_label(Role::Label, full).rect();
        // What is scrolled out of the dialog's rows has no height left.
        assert!(note.height() > 5.0 && note.bottom() < h.get_by_role_and_label(Role::Button, "OK").rect().top(), "{note:?} is not in view");
    }
}

#[test]
fn ok_adds_the_fields_set_through_the_widgets_as_one_undo_step() {
    let mut h = harness(SoundApp::new(engine(), None, Services::default()));
    add_marker_key(&mut h);
    h.event(Event::Text("Bridge".into()));
    h.run_steps(1);
    type_number(&mut h, 7);
    click(&mut h, Role::RadioButton, "Yellow");
    assert!(h.query_by_role_and_label(Role::Label, "Yellow").is_some(), "the chosen colour is named in text");
    h.get_by_role_and_label(Role::MultilineTextInput, "Comments").focus();
    h.run_steps(1);
    h.event(Event::Text("louder".into()));
    h.run_steps(1);
    click(&mut h, Role::Button, "OK");
    assert_eq!(h.state().dialogs.open_name(), None);
    let m = named(&h, "Bridge");
    assert_eq!((m.number, m.color, m.comments.as_str(), m.kind), (7, Some(SWATCHES[2].1), "louder", MarkerKind::Marker));
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(markers(&h).iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["Verse"], "one undo takes the new location away");
}

/// Tabs from Name, where the dialog starts, to Number, and types `n` over the number it shows.
fn type_number(h: &mut Harness<'_, SoundApp>, n: u32) {
    press(h, Key::Tab);
    assert!(h.get_by_role_and_label(Role::SpinButton, "Number").is_focused(), "Tab goes from Name to Number");
    h.event(Event::Text(n.to_string()));
    h.run_steps(2);
}

#[test]
fn enter_on_a_focused_swatch_radio_or_cancel_acts_on_it_and_does_not_add() {
    let mut h = harness(SoundApp::new(engine(), None, Services::default()));
    add_marker_key(&mut h);
    enter_on(&mut h, Role::RadioButton, "Red");
    enter_on(&mut h, Role::RadioButton, "Selection");
    let Some(soundcraft_ui_egui::dialogs::Dialog::MemoryLocation(d)) = &h.state().dialogs.open else { panic!("the dialog closed") };
    assert_eq!((d.color, d.kind), (Some(SWATCHES[0].1), MarkerKind::Selection));
    assert_eq!(markers(&h).len(), 1);
    enter_on(&mut h, Role::Button, "Cancel");
    assert_eq!(h.state().dialogs.open_name(), None);
    assert_eq!(markers(&h).len(), 1);
}

#[test]
fn switching_to_selection_takes_the_timeline_selection() {
    let mut engine = engine();
    engine.session_mut().edit.selection = Range::new(10_000, 30_000);
    let mut app = SoundApp::new(engine, None, Services::default());
    soundcraft_ui_egui::menus::invoke_shortcut_dialog(&mut app, "markers.add");
    let mut h = harness(app);
    click(&mut h, Role::RadioButton, "Selection");
    click(&mut h, Role::Button, "OK");
    let m = markers(&h).into_iter().find(|m| m.name != "Verse").expect("added");
    assert_eq!((m.kind, m.start, m.end), (MarkerKind::Selection, 10_000, 30_000));
}

#[test]
fn a_new_location_starts_with_a_free_number_after_the_highest_possible_one() {
    let mut engine = engine();
    engine.execute("markers.add", &json!({"name": "Last", "at": 200_000, "number": u32::MAX})).unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    soundcraft_ui_egui::menus::invoke_shortcut_dialog(&mut app, "markers.add");
    let mut h = harness(app);
    click(&mut h, Role::Button, "OK");
    assert_eq!(markers(&h).len(), 3, "OK was not held back by a taken number");
    let numbers: std::collections::BTreeSet<u32> = markers(&h).iter().map(|m| m.number).collect();
    assert_eq!(numbers.len(), 3);
}

#[test]
fn a_taken_number_keeps_ok_from_adding() {
    let mut h = harness(SoundApp::new(engine(), None, Services::default()));
    add_marker_key(&mut h);
    let taken = named(&h, "Verse").number;
    type_number(&mut h, taken);
    let Some(soundcraft_ui_egui::dialogs::Dialog::MemoryLocation(d)) = &h.state().dialogs.open else { panic!("the dialog closed") };
    assert_eq!(d.number, taken);
    click(&mut h, Role::Button, "OK");
    assert_eq!(markers(&h).len(), 1, "the duplicate number is not added");
    assert_eq!(h.state().dialogs.open_name(), Some("new_memory_location"), "the dialog stays open to fix it");
}

#[test]
fn adding_during_playback_keeps_where_the_dialog_opened() {
    for ok in [true, false] {
        let mut h = harness(SoundApp::new(engine(), None, Services::default()));
        h.state_mut().engine.session_mut().edit.selection = Range::new(10_000, 30_000);
        h.state_mut().engine.transport.playing = true;
        h.state_mut().engine.transport.position = 50_000;
        soundcraft_ui_egui::menus::invoke_shortcut_dialog(h.state_mut(), "markers.add");
        h.run_steps(2);
        h.state_mut().engine.transport.position = 150_000;
        h.run_steps(2);
        if ok {
            // A trip through Selection, which takes the timeline selection, gives the playhead position back.
            click(&mut h, Role::RadioButton, "Selection");
            click(&mut h, Role::RadioButton, "Marker");
            click(&mut h, Role::Button, "OK");
            let m = markers(&h).into_iter().find(|m| m.name != "Verse").expect("added");
            assert_eq!((m.kind, m.start, m.end), (MarkerKind::Marker, 50_000, 50_000), "where the playhead was when the dialog opened");
        } else {
            click(&mut h, Role::Button, "Cancel");
            assert_eq!(markers(&h).len(), 1);
        }
    }
}

/// With the selections unlinked, a new marker goes where the counters are, as one added during playback does (#1925).
#[test]
fn an_unlinked_new_marker_goes_where_play_starts() {
    let mut engine = engine();
    let edit = &mut engine.session_mut().edit;
    (edit.selection, edit.timeline_selection, edit.link_timeline_edit) = (Range::new(10_000, 30_000), Range::point(50_000), false);
    let mut app = SoundApp::new(engine, None, Services::default());
    soundcraft_ui_egui::menus::invoke_shortcut_dialog(&mut app, "markers.add");
    let mut h = harness(app);
    click(&mut h, Role::Button, "OK");
    let m = markers(&h).into_iter().find(|m| m.name != "Verse").expect("added");
    assert_eq!((m.kind, m.start, m.end), (MarkerKind::Marker, 50_000, 50_000));
}

#[test]
fn a_custom_colour_stays_offered_after_picking_another() {
    let mut engine = engine();
    let id = engine.session().markers[0].id;
    engine.execute("markers.edit", &json!({"id": id.0, "color": [1, 2, 3]})).unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    assert!(app.dialogs.open_edit_marker(&app.engine, id));
    let mut h = harness(app);
    click(&mut h, Role::RadioButton, "Red");
    click(&mut h, Role::RadioButton, "Original color");
    click(&mut h, Role::Button, "OK");
    assert_eq!(named(&h, "Verse").color, Some([1, 2, 3]));
}

#[test]
fn an_edited_location_survives_save_and_reopen() {
    let dir = std::env::temp_dir().join(format!("soundcraft-ui-marker-dialog-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Song.scraft");
    let mut engine = engine();
    engine.execute("view.ruler_markers2", &json!({"visible": true})).unwrap();
    engine.execute("markers.add", &json!({"name": "Plain", "at": 300_000, "color": [9, 9, 9]})).unwrap();
    let verse = engine.session().markers.iter().find(|m| m.name == "Verse").map(|m| m.id).expect("Verse");
    engine.execute("markers.edit", &json!({"id": verse.0, "color": [1, 2, 3]})).unwrap();
    let plain = engine.session().markers.iter().find(|m| m.name == "Plain").map(|m| m.id).expect("Plain");
    engine.session_mut().edit.selection = Range::new(12_345, 67_891);
    let mut app = SoundApp::new(engine, None, Services::default());

    // Verse: renamed, renumbered, made a selection over the timeline selection, put on ruler 2, given comments.
    assert!(app.dialogs.open_edit_marker(&app.engine, verse));
    let mut h = harness(app);
    h.event(Event::Text("Refrão".into()));
    h.run_steps(1);
    type_number(&mut h, 42);
    click(&mut h, Role::RadioButton, "Selection");
    h.get_by_role_and_label(Role::ComboBox, "Ruler").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::ListBoxOption, "Markers 2").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::MultilineTextInput, "Comments").focus();
    h.run_steps(1);
    // Accented Latin, a music sign and an emoji: non-ASCII that egui's bundled fonts draw on every runner, unlike CJK.
    h.event(Event::Text("Première ligne".into()));
    press(&mut h, Key::Enter);
    h.event(Event::Text("Ça sonne très bien ♫ 🎵".into()));
    h.run_steps(1);
    click(&mut h, Role::Button, "OK");
    assert_eq!(h.state().dialogs.open_name(), None);

    // Plain: its colour cleared.
    let app = h.state_mut();
    assert!(app.dialogs.open_edit_marker(&app.engine, plain));
    h.run_steps(2);
    click(&mut h, Role::RadioButton, "No color");
    click(&mut h, Role::Button, "OK");

    let before = markers(&h);
    h.state_mut().run("session.save_as", json!({"path": path})).unwrap();
    let mut reopened = soundcraft_engine::Engine::default();
    reopened.execute("session.open", &json!({"path": path})).unwrap();
    assert_eq!(reopened.session().markers, before, "every field comes back as saved");
    let refrao = before.iter().find(|m| m.name == "Refrão").expect("renamed");
    assert_eq!((refrao.kind, refrao.start, refrao.end, refrao.ruler, refrao.color), (MarkerKind::Selection, 12_345, 67_891, 2, Some([1, 2, 3])));
    assert_eq!(refrao.comments, "Première ligne\nÇa sonne très bien ♫ 🎵");
    assert_eq!(refrao.number, 42);
    assert_eq!(before.iter().find(|m| m.name == "Plain").map(|m| m.color), Some(None));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_programmatic_add_opens_no_dialog() {
    let mut app = SoundApp::new(engine(), None, Services::default());
    app.run("markers.add", json!({"name": "Direct"})).unwrap();
    assert_eq!(app.dialogs.open_name(), None);
    assert!(app.engine.session().markers.iter().any(|m| m.name == "Direct"));
}

#[test]
fn renaming_a_ranged_marker_keeps_its_range() {
    let mut engine = engine();
    let r = engine.execute("markers.add", &json!({"name": "Long", "start": 1000, "end": 5000})).unwrap();
    let id = soundcraft_model::MarkerId(r["id"].as_u64().unwrap());
    let mut app = SoundApp::new(engine, None, Services::default());
    assert!(app.dialogs.open_edit_marker(&app.engine, id));
    let mut h = harness(app);
    h.event(Event::Text("Longer".into()));
    h.run_steps(1);
    click(&mut h, Role::Button, "OK");
    let m = named(&h, "Longer");
    assert_eq!((m.kind, m.start, m.end), (MarkerKind::Marker, 1000, 5000), "a rename does not reshape the location");
}

#[test]
fn ok_on_an_unchanged_location_leaves_no_undo_step() {
    let mut app = SoundApp::new(engine(), None, Services::default());
    let id = app.engine.session().markers[0].id;
    assert!(app.dialogs.open_edit_marker(&app.engine, id));
    let mut h = harness(app);
    click(&mut h, Role::Button, "OK");
    assert_eq!(h.state().dialogs.open_name(), None);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert!(markers(&h).is_empty(), "the one undo step is the fixture's Verse");
}

#[test]
fn toggling_type_keeps_an_existing_selections_range() {
    let mut engine = engine();
    let r = engine.execute("markers.add", &json!({"name": "Sel", "kind": "selection", "start": 10_000, "end": 30_000})).unwrap();
    let id = soundcraft_model::MarkerId(r["id"].as_u64().unwrap());
    engine.session_mut().edit.selection = Range::new(50_000, 80_000);
    let mut app = SoundApp::new(engine, None, Services::default());
    assert!(app.dialogs.open_edit_marker(&app.engine, id));
    let mut h = harness(app);
    click(&mut h, Role::RadioButton, "Marker");
    click(&mut h, Role::RadioButton, "Selection");
    click(&mut h, Role::Button, "OK");
    let m = named(&h, "Sel");
    assert_eq!((m.kind, m.start, m.end), (MarkerKind::Selection, 10_000, 30_000), "its own range, not the timeline's");
}

/// Replaces the text of the field labelled `label` with `text`, as typed.
fn retype(h: &mut Harness<'_, SoundApp>, label: &str, text: &str) {
    h.get_by_role_and_label(Role::TextInput, label).focus();
    h.run_steps(1);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(1);
    h.event(Event::Text(text.into()));
    h.run_steps(2);
}

#[test]
fn typed_start_and_end_are_checked_and_used_exactly() {
    let mut engine = engine();
    engine.execute("view.main_counter", &json!({"format": "samples"})).unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    soundcraft_ui_egui::menus::invoke_shortcut_dialog(&mut app, "markers.add");
    let mut h = harness(app);
    click(&mut h, Role::RadioButton, "Selection");

    retype(&mut h, "Start", "soon");
    assert!(h.query_by_role_and_label(Role::Label, "The start is not a position.").is_some());
    click(&mut h, Role::Button, "OK");
    assert_eq!(markers(&h).len(), 1, "OK adds nothing while Start is not a position");

    retype(&mut h, "Start", "50000");
    retype(&mut h, "End", "20000");
    assert!(h.query_by_role_and_label(Role::Label, "The end is before the start.").is_some());
    click(&mut h, Role::Button, "OK");
    assert_eq!(markers(&h).len(), 1, "OK adds nothing while End is before Start");

    retype(&mut h, "End", "70000");
    click(&mut h, Role::Button, "OK");
    let m = markers(&h).into_iter().find(|m| m.name != "Verse").expect("added");
    assert_eq!((m.kind, m.start, m.end), (MarkerKind::Selection, 50_000, 70_000));
}

#[test]
fn toggling_type_twice_keeps_an_existing_markers_start() {
    let mut engine = engine();
    engine.session_mut().edit.selection = Range::new(10_000, 30_000);
    let mut app = SoundApp::new(engine, None, Services::default());
    let id = app.engine.session().markers[0].id;
    assert!(app.dialogs.open_edit_marker(&app.engine, id));
    let mut h = harness(app);
    for _ in 0..2 {
        click(&mut h, Role::RadioButton, "Selection");
        click(&mut h, Role::RadioButton, "Marker");
    }
    // A rename, so OK runs an edit rather than closing an unchanged one.
    retype(&mut h, "Name", "Verse 2");
    click(&mut h, Role::Button, "OK");
    let m = named(&h, "Verse 2");
    assert_eq!((m.kind, m.start, m.end), (MarkerKind::Marker, 96_000, 96_000), "the marker stays where it was");
}

#[test]
fn a_start_past_the_latest_position_keeps_ok_from_adding() {
    let mut engine = engine();
    engine.execute("view.main_counter", &json!({"format": "samples"})).unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    soundcraft_ui_egui::menus::invoke_shortcut_dialog(&mut app, "markers.add");
    let mut h = harness(app);
    retype(&mut h, "Start", &(soundcraft_time::MAX_POSITION + 1).to_string());
    assert!(h.query_by_role_and_label(Role::Label, "The start is later than a session can reach.").is_some());
    click(&mut h, Role::Button, "OK");
    assert_eq!(markers(&h).len(), 1, "OK adds nothing the engine would move to another position");
}

#[test]
fn a_range_moved_while_the_dialog_is_open_saves_the_range_it_shows() {
    let mut engine = engine();
    engine.execute("view.main_counter", &json!({"format": "samples"})).unwrap();
    let r = engine.execute("markers.add", &json!({"name": "Sel", "kind": "selection", "start": 1000, "end": 5000})).unwrap();
    let id = soundcraft_model::MarkerId(r["id"].as_u64().unwrap());
    let mut app = SoundApp::new(engine, None, Services::default());
    assert!(app.dialogs.open_edit_marker(&app.engine, id));
    let mut h = harness(app);
    // Another client moves the end while the dialog still shows 1000 to 5000.
    h.state_mut().engine.execute("markers.edit", &json!({"id": id.0, "end": 2000})).unwrap();
    retype(&mut h, "Start", "3000");
    click(&mut h, Role::Button, "OK");
    let m = named(&h, "Sel");
    assert_eq!((m.kind, m.start, m.end), (MarkerKind::Selection, 3000, 5000), "the range OK accepted");
}

#[test]
fn a_selection_ending_past_the_latest_position_can_still_be_renamed() {
    let mut engine = engine();
    let r = engine.execute("markers.add", &json!({"name": "Far", "kind": "selection", "start": 1000, "end": 5000})).unwrap();
    let id = r["id"].as_u64().unwrap();
    // A move keeps the length, so the end lands past the latest position a start can have.
    engine.execute("markers.edit", &json!({"id": id, "at": soundcraft_time::MAX_POSITION})).unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    assert!(app.dialogs.open_edit_marker(&app.engine, soundcraft_model::MarkerId(id)));
    let mut h = harness(app);
    retype(&mut h, "Name", "Farther");
    click(&mut h, Role::Button, "OK");
    let m = named(&h, "Farther");
    let max = soundcraft_time::MAX_POSITION;
    assert_eq!((m.kind, m.start, m.end), (MarkerKind::Selection, max, max + 4000), "a rename leaves the range alone");
}

#[test]
fn a_number_taken_while_the_dialog_is_open_does_not_block_a_rename() {
    let mut engine = engine();
    let a = engine.execute("markers.add", &json!({"name": "A", "at": 1000, "number": 7})).unwrap()["id"].as_u64().unwrap();
    let b = engine.execute("markers.add", &json!({"name": "B", "at": 2000, "number": 8})).unwrap()["id"].as_u64().unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    assert!(app.dialogs.open_edit_marker(&app.engine, soundcraft_model::MarkerId(a)));
    let mut h = harness(app);
    // Another client gives A a new number and A's old one to B.
    h.state_mut().engine.execute("markers.edit", &json!({"id": a, "renumber": 9})).unwrap();
    h.state_mut().engine.execute("markers.edit", &json!({"id": b, "renumber": 7})).unwrap();
    retype(&mut h, "Name", "A2");
    click(&mut h, Role::Button, "OK");
    assert_eq!(named(&h, "A2").number, 9, "renamed, keeping the number it was given");
}

#[test]
fn a_rename_after_another_command_moves_the_range_keeps_the_move() {
    let mut engine = engine();
    let r = engine.execute("markers.add", &json!({"name": "Sel", "kind": "selection", "start": 1000, "end": 5000})).unwrap();
    let id = r["id"].as_u64().unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    assert!(app.dialogs.open_edit_marker(&app.engine, soundcraft_model::MarkerId(id)));
    let mut h = harness(app);
    h.state_mut().engine.execute("markers.edit", &json!({"id": id, "end": 2000})).unwrap();
    retype(&mut h, "Name", "Sel 2");
    click(&mut h, Role::Button, "OK");
    let m = named(&h, "Sel 2");
    assert_eq!((m.start, m.end), (1000, 2000), "a rename does not put back the range the dialog opened with");
}

#[test]
fn a_start_typed_after_another_command_moved_it_keeps_an_end_past_the_latest_position() {
    let max = soundcraft_time::MAX_POSITION;
    let mut engine = engine();
    engine.execute("view.main_counter", &json!({"format": "samples"})).unwrap();
    let r = engine.execute("markers.add", &json!({"name": "Far", "kind": "selection", "start": 1000, "end": 5000})).unwrap();
    let id = r["id"].as_u64().unwrap();
    engine.execute("markers.edit", &json!({"id": id, "at": max})).unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    assert!(app.dialogs.open_edit_marker(&app.engine, soundcraft_model::MarkerId(id)));
    let mut h = harness(app);
    // Another client moves the start while the dialog is open; the end stays where the dialog shows it.
    h.state_mut().engine.execute("markers.edit", &json!({"id": id, "start": max - 1000})).unwrap();
    retype(&mut h, "Start", &(max - 2000).to_string());
    click(&mut h, Role::Button, "OK");
    let m = named(&h, "Far");
    assert_eq!((m.kind, m.start, m.end), (MarkerKind::Selection, max - 2000, max + 4000), "the typed start, the end it had");
}

#[test]
fn a_start_another_command_already_set_keeps_a_ranged_markers_end() {
    let mut engine = engine();
    engine.execute("view.main_counter", &json!({"format": "samples"})).unwrap();
    let r = engine.execute("markers.add", &json!({"name": "Long", "start": 1000, "end": 5000})).unwrap();
    let id = r["id"].as_u64().unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    assert!(app.dialogs.open_edit_marker(&app.engine, soundcraft_model::MarkerId(id)));
    let mut h = harness(app);
    h.state_mut().engine.execute("markers.edit", &json!({"id": id, "start": 2000})).unwrap();
    retype(&mut h, "Start", "2000");
    click(&mut h, Role::Button, "OK");
    let m = named(&h, "Long");
    assert_eq!((m.kind, m.start, m.end), (MarkerKind::Marker, 2000, 5000), "the end stays");
}

#[test]
fn choosing_marker_after_another_command_undoes_to_a_ranged_marker_makes_it_a_point() {
    let mut engine = engine();
    let r = engine.execute("markers.add", &json!({"name": "Long", "start": 1000, "end": 5000})).unwrap();
    let id = r["id"].as_u64().unwrap();
    engine.execute("markers.edit", &json!({"id": id, "kind": "selection"})).unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    assert!(app.dialogs.open_edit_marker(&app.engine, soundcraft_model::MarkerId(id)));
    let mut h = harness(app);
    // Another client undoes the change to a selection, so it is the ranged marker it was.
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(named(&h, "Long").kind, MarkerKind::Marker);
    click(&mut h, Role::RadioButton, "Marker");
    click(&mut h, Role::Button, "OK");
    let m = named(&h, "Long");
    assert_eq!((m.kind, m.start, m.end), (MarkerKind::Marker, 1000, 1000), "the point marker the dialog showed");
}

fn enter(repeat: bool) -> Event {
    Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat, modifiers: Modifiers::NONE }
}

#[test]
fn an_enter_held_on_the_timeline_opens_the_dialog_and_adds_nothing() {
    let mut h = harness(SoundApp::new(engine(), None, Services::default()));
    click_timeline(&mut h);
    // The add-marker key, held: its repeats reach the dialog it opened.
    h.event(enter(false));
    h.run_steps(1);
    for _ in 0..3 {
        h.event(enter(true));
        h.run_steps(1);
    }
    h.run_steps(2);
    assert_eq!(h.state().dialogs.open_name(), Some("new_memory_location"), "the held Enter's repeats press no OK");
    assert_eq!(markers(&h).len(), 1, "nothing was added");
}

#[test]
fn a_host_clients_ok_with_a_taken_number_keeps_the_dialog_open_with_the_reason() {
    let mut app = SoundApp::new(engine(), None, Services::default());
    soundcraft_ui_egui::menus::invoke_shortcut_dialog(&mut app, "markers.add");
    let mut h = harness(app);
    let open = h.state().framework_dialogs.open_dialogs();
    let id = open.iter().find(|d| d.key.as_deref() == Some("markers.add")).expect("the dialog is on the dialog host").id;
    let taken = named(&h, "Verse").number;
    let ctx = h.ctx.clone();
    // The client sets the number and presses OK between two passes, before the dialog has shown the number.
    h.state_mut().framework_dialogs.set_json_field(&ctx, id, "number", json!(taken)).unwrap();
    h.state_mut().framework_dialogs.confirm_by_id(&ctx, id);
    h.run_steps(3);
    assert_eq!(h.state().dialogs.open_name(), Some("new_memory_location"), "the dialog stays open to fix it");
    assert_eq!(markers(&h).len(), 1, "the taken number is not added");
    assert!(h.query_by_role_and_label(Role::Label, "Another memory location already has this number.").is_some(), "it says why");
    h.state_mut().framework_dialogs.set_json_field(&ctx, id, "number", json!(taken + 1)).unwrap();
    h.run_steps(2);
    h.state_mut().framework_dialogs.confirm_by_id(&ctx, id);
    h.run_steps(3);
    assert_eq!(h.state().dialogs.open_name(), None, "OK with a free number closes the dialog");
    assert!(markers(&h).iter().any(|m| m.number == taken + 1), "and adds the location");
    h.run_steps(1);
    let left = h.state_mut().framework_dialogs.take_by_id::<craft_ui::patterns::form_dialogs::HostedParamDialog>(id);
    assert!(left.is_none(), "the closed form leaves no result on the dialog host");
}

#[test]
fn the_type_options_keep_their_caption() {
    let (h, _) = hosted_new(SoundApp::new(engine(), None, Services::default()));
    assert!(h.query_by_role_and_label(Role::Label, "Type").is_some(), "Type shows beside its options");
}

#[test]
fn an_edit_set_in_the_place_of_another_shows_its_own_location() {
    let mut engine = engine();
    engine.execute("markers.add", &json!({"name": "Chorus", "at": 200_000})).unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    let (verse, chorus) = (app.engine.session().markers[0].id, app.engine.session().markers[1].id);
    assert!(app.dialogs.open_edit_marker(&app.engine, verse));
    let mut h = harness(app);
    let app = h.state_mut();
    assert!(app.dialogs.open_edit_marker(&app.engine, chorus));
    h.run_steps(3);
    let Some(soundcraft_ui_egui::dialogs::Dialog::MemoryLocation(d)) = &h.state().dialogs.open else { panic!("the dialog closed") };
    assert_eq!(d.name, "Chorus", "the dialog holds Chorus's values, not the form Verse left");
    click(&mut h, Role::Button, "OK");
    assert_eq!(h.state().dialogs.open_name(), None);
    let names: Vec<_> = markers(&h).iter().map(|m| m.name.clone()).collect();
    assert_eq!(names, ["Verse", "Chorus"], "OK on the unchanged edit renames nothing");
}

/// The new-location dialog opened by its menu, on the dialog host, and its host id.
fn hosted_new(app: SoundApp) -> (Harness<'static, SoundApp>, craft_ui::dialog::DialogId) {
    let mut app = app;
    soundcraft_ui_egui::menus::invoke_shortcut_dialog(&mut app, "markers.add");
    let h = harness(app);
    let open = h.state().framework_dialogs.open_dialogs();
    let id = open.iter().find(|d| d.key.as_deref() == Some("markers.add")).expect("the dialog is on the dialog host").id;
    (h, id)
}

#[test]
fn a_selection_a_host_client_switched_to_keeps_its_range_through_a_refused_ok() {
    let mut engine = engine();
    engine.session_mut().edit.selection = Range::new(10_000, 30_000);
    let (mut h, id) = hosted_new(SoundApp::new(engine, None, Services::default()));
    let taken = named(&h, "Verse").number;
    let ctx = h.ctx.clone();
    // Between two passes: Type to Selection, which takes the timeline selection, and a taken number, then OK.
    h.state_mut().framework_dialogs.set_json_field(&ctx, id, "kind", json!("selection")).unwrap();
    h.state_mut().framework_dialogs.set_json_field(&ctx, id, "number", json!(taken)).unwrap();
    h.state_mut().framework_dialogs.confirm_by_id(&ctx, id);
    h.run_steps(3);
    assert_eq!(markers(&h).len(), 1, "the taken number is refused");
    assert!(h.query_by_role_and_label(Role::Label, "Another memory location already has this number.").is_some(), "it says why");
    h.state_mut().framework_dialogs.set_json_field(&ctx, id, "number", json!(taken + 1)).unwrap();
    h.run_steps(2);
    h.state_mut().framework_dialogs.confirm_by_id(&ctx, id);
    h.run_steps(3);
    let m = markers(&h).into_iter().find(|m| m.name != "Verse").expect("added once the number is free");
    assert_eq!((m.kind, m.start, m.end), (MarkerKind::Selection, 10_000, 30_000), "with the range the switch took");
}

#[test]
fn a_host_clients_ok_right_after_it_fixes_the_number_is_taken() {
    let (mut h, id) = hosted_new(SoundApp::new(engine(), None, Services::default()));
    let taken = named(&h, "Verse").number;
    let ctx = h.ctx.clone();
    h.state_mut().framework_dialogs.set_json_field(&ctx, id, "number", json!(taken)).unwrap();
    h.run_steps(2);
    assert!(h.query_by_role_and_label(Role::Label, "Another memory location already has this number.").is_some(), "the form shows why OK is off");
    // The client fixes the number and presses OK before a pass has shown the fix.
    h.state_mut().framework_dialogs.set_json_field(&ctx, id, "number", json!(taken + 1)).unwrap();
    h.state_mut().framework_dialogs.confirm_by_id(&ctx, id);
    h.run_steps(3);
    assert_eq!(h.state().dialogs.open_name(), None, "the client's OK closes the dialog");
    assert!(markers(&h).iter().any(|m| m.number == taken + 1), "and adds the location");
}

#[test]
fn a_color_out_of_range_from_a_host_client_is_refused_and_keeps_the_color() {
    let mut engine = engine();
    engine.execute("markers.edit", &json!({"number": 1, "color": [200, 40, 40]})).unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    let verse = app.engine.session().markers[0].id;
    assert!(app.dialogs.open_edit_marker(&app.engine, verse));
    let mut h = harness(app);
    let open = h.state().framework_dialogs.open_dialogs();
    let id = open.iter().find(|d| d.key.as_deref() == Some("markers.edit")).expect("the dialog is on the dialog host").id;
    let ctx = h.ctx.clone();
    h.state_mut().framework_dialogs.set_json_field(&ctx, id, "color", json!([256, 0, 0])).unwrap();
    h.run_steps(2);
    h.state_mut().framework_dialogs.confirm_by_id(&ctx, id);
    h.run_steps(3);
    assert_eq!(h.state().dialogs.open_name(), Some("edit_memory_location"), "the dialog stays open");
    assert_eq!(named(&h, "Verse").color, Some([200, 40, 40]), "the location keeps its colour");
    assert!(h.query_by_role_and_label(Role::Label, "The color must be three whole numbers from 0 to 255.").is_some(), "it says why");
}

#[test]
fn no_color_replaces_a_color_out_of_range_from_a_host_client() {
    let mut engine = engine();
    engine.execute("markers.edit", &json!({"number": 1, "color": [200, 40, 40]})).unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    let verse = app.engine.session().markers[0].id;
    assert!(app.dialogs.open_edit_marker(&app.engine, verse));
    let mut h = harness(app);
    let open = h.state().framework_dialogs.open_dialogs();
    let id = open.iter().find(|d| d.key.as_deref() == Some("markers.edit")).expect("the dialog is on the dialog host").id;
    let ctx = h.ctx.clone();
    h.state_mut().framework_dialogs.set_json_field(&ctx, id, "color", json!([256, 0, 0])).unwrap();
    h.run_steps(2);
    // The value is not a colour, so No color is not shown chosen, and picking it replaces the value.
    click(&mut h, Role::RadioButton, "No color");
    h.run_steps(2);
    click(&mut h, Role::Button, "OK");
    assert_eq!(h.state().dialogs.open_name(), None, "OK closes the dialog once the colour is fixed");
    assert_eq!(named(&h, "Verse").color, None, "with no colour");
}

#[test]
fn a_refusal_for_a_taken_number_ends_when_another_command_frees_the_number() {
    let (mut h, id) = hosted_new(SoundApp::new(engine(), None, Services::default()));
    let verse = named(&h, "Verse");
    let ctx = h.ctx.clone();
    h.state_mut().framework_dialogs.set_json_field(&ctx, id, "number", json!(verse.number)).unwrap();
    h.state_mut().framework_dialogs.confirm_by_id(&ctx, id);
    h.run_steps(3);
    let reason = "Another memory location already has this number.";
    assert!(h.query_by_role_and_label(Role::Label, reason).is_some(), "the refused OK says why");
    // Verse moves to another number: the form's values stay, but the number is free now.
    h.state_mut().engine.execute("markers.edit", &json!({"id": verse.id.0, "renumber": verse.number + 7})).unwrap();
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Label, reason).is_none(), "the refusal no longer shows");
    click(&mut h, Role::Button, "OK");
    assert_eq!(h.state().dialogs.open_name(), None, "OK closes the dialog");
    assert!(markers(&h).iter().any(|m| m.number == verse.number && m.name != "Verse"), "and adds the location");
}

#[test]
fn a_host_clients_ok_right_after_a_command_frees_the_number_is_taken() {
    let (mut h, id) = hosted_new(SoundApp::new(engine(), None, Services::default()));
    let verse = named(&h, "Verse");
    let ctx = h.ctx.clone();
    h.state_mut().framework_dialogs.set_json_field(&ctx, id, "number", json!(verse.number)).unwrap();
    h.run_steps(2);
    let reason = "Another memory location already has this number.";
    assert!(h.query_by_role_and_label(Role::Label, reason).is_some(), "the form shows why OK is off");
    // A command that leaves the number taken, then OK, with no pass in between: still refused.
    h.state_mut().run("markers.edit", json!({"id": verse.id.0, "rename": "Verse 2"})).unwrap();
    h.state_mut().framework_dialogs.confirm_by_id(&ctx, id);
    h.run_steps(3);
    assert_eq!(h.state().dialogs.open_name(), Some("new_memory_location"), "a number still taken keeps the dialog open");
    assert_eq!(markers(&h).len(), 1, "and adds nothing");
    // The client frees the number and presses OK before a pass has seen the change.
    h.state_mut().run("markers.edit", json!({"id": verse.id.0, "renumber": verse.number + 7})).unwrap();
    h.state_mut().framework_dialogs.confirm_by_id(&ctx, id);
    h.run_steps(3);
    assert_eq!(h.state().dialogs.open_name(), None, "the client's OK closes the dialog");
    assert!(markers(&h).iter().any(|m| m.number == verse.number && m.name != "Verse 2"), "and adds the location");
}

/// A track marker's full editor is reachable from the keyboard: the row's Edit button takes the focus and Enter
/// opens the memory-location dialog for that marker, not the ruler's.
#[test]
fn enter_on_a_track_markers_edit_button_opens_its_full_editor() {
    let mut app = SoundApp::new(engine(), None, Services::default());
    let track = app.engine.session().tracks[0].id.0;
    app.run("markers.add", json!({"name": "Owner", "at": 48000, "track": track})).unwrap();
    app.run("ui.dock", json!({"operation": "open", "panel": "memory"})).unwrap();
    let marker = app.engine.session().markers.iter().find(|m| m.name == "Owner").map(|m| (m.id, m.number)).unwrap();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    assert_eq!(h.state().dialogs.open_name(), None, "nothing is open until the row's Edit is used");
    enter_on(&mut h, Role::Button, &format!("Edit #{} Owner", marker.1));
    assert_eq!(h.state().dialogs.open_name(), Some("edit_memory_location"), "Enter on Edit opens the full editor");
    // The dialog edits the track marker the row names, so changing its time keeps its owner.
    assert!(h.query_all_by_role_and_label(Role::TextInput, "Start").count() > 0, "the dialog shows the marker's start");
    press(&mut h, Key::Escape);
    assert_eq!(h.state().dialogs.open_name(), None);
    let same = h.state().engine.session().markers.iter().any(|m| m.id == marker.0 && m.name == "Owner");
    assert!(same, "Escape leaves the marker as it was");
}

/// A name typed into a Memory Locations row and then typed back is not kept: a rename made
/// elsewhere afterwards shows in the row, and leaving the field doesn't undo it.
#[test]
fn a_name_typed_back_in_memory_locations_does_not_undo_a_later_rename() {
    use egui_kittest::kittest::NodeT;
    let mut app = SoundApp::new(engine(), None, Services::default());
    app.run("ui.dock", json!({"operation": "open", "panel": "memory"})).unwrap();
    let number = app.engine.session().markers[0].number;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    let field = |h: &Harness<'_, SoundApp>, value: &str| {
        h.query_all_by_role_and_label(Role::TextInput, "Name")
            .find(|n| n.accesskit_node().value().as_deref() == Some(value))
            .map(|n| n.rect().center())
    };
    let at = field(&h, "Verse").expect("the row's name field");
    let click = |h: &mut Harness<'_, SoundApp>, at: Pos2| {
        h.event(Event::PointerMoved(at));
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        h.run_steps(2);
    };
    click(&mut h, at);
    h.key_press(Key::End);
    h.event(Event::Text("x".into()));
    h.run_steps(1);
    h.key_press(Key::Backspace);
    h.run_steps(1);
    // Leave the field with its name as it was: nothing is renamed.
    click(&mut h, pos2(5.0, 995.0));
    assert_eq!(h.state().engine.session().markers[0].name, "Verse");

    h.state_mut().run("markers.edit", json!({"number": number, "rename": "Chorus"})).unwrap();
    h.run_steps(2);
    let at = field(&h, "Chorus").expect("the row shows the new name");
    click(&mut h, at);
    click(&mut h, pos2(5.0, 995.0));
    assert_eq!(h.state().engine.session().markers[0].name, "Chorus");
}

/// Not the position that far from the start of the session, which counts from bar 1 and from its start time.
#[test]
fn memory_locations_show_how_long_a_selection_is() {
    use soundcraft_time::TimeFormat;
    let mut app = SoundApp::new(engine(), None, Services::default());
    app.run("ui.dock", json!({"operation": "open", "panel": "memory"})).unwrap();
    // Two bars at 120 BPM, in a session that starts at one hour.
    app.run("markers.add", json!({"name": "Chorus", "kind": "selection", "start": 96_000, "end": 288_000})).unwrap();
    app.engine.session_mut().timecode_start = 3_600 * 48_000;
    let mut h = harness(app);
    for (format, length) in [(TimeFormat::BarsBeats, "2| 0| 000"), (TimeFormat::Timecode, "00:00:04:00")] {
        h.state_mut().engine.session_mut().edit.main_counter = format;
        h.run_steps(2);
        assert_eq!(h.query_all_by_label(length).count(), 1, "{format:?}");
    }
}

/// The list is scrolled while a name is typed: the name is kept once something else is clicked, also after a visit to
/// another app.
#[test]
fn a_name_typed_in_memory_locations_survives_a_scroll() {
    for other_app in [false, true] {
        let names = names_after_typing_and_scrolling(other_app);
        assert_eq!(names[1], "Door slam", "the typed name is kept, another app was in front: {other_app}: {names:?}");
    }
}

fn names_after_typing_and_scrolling(other_app: bool) -> Vec<String> {
    let mut app = SoundApp::new(engine(), None, Services::default());
    for i in 2..60 {
        app.run("markers.add", json!({"name": format!("Loc {i}"), "at": i * 48_000})).unwrap();
    }
    app.run("window.memory_locations", json!({"value": true})).unwrap();
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 900.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        },
        app,
    );
    h.run_steps(4);
    let name = |h: &Harness<'_, SoundApp>, nth| h.get_all_by_role_and_label(Role::TextInput, "Name").nth(nth).unwrap().rect().center();
    let at = name(&h, 1);
    let click = |h: &mut Harness<'_, SoundApp>, pos| {
        h.event(Event::PointerMoved(pos));
        for pressed in [true, false] {
            h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        }
        h.run_steps(3);
    };
    click(&mut h, at);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.event(Event::Text("Door slam".into()));
    h.run_steps(2);
    let modifiers = Modifiers::NONE;
    let (unit, phase, source) = (egui::MouseWheelUnit::Point, egui::TouchPhase::Move, egui::MouseWheelSource::Unknown);
    h.event(Event::MouseWheel { unit, delta: vec2(0.0, -600.0), phase, source, modifiers });
    h.run_steps(20);
    if other_app {
        for focused in [false, true] {
            h.input_mut().focused = focused;
            h.event(Event::WindowFocused(focused));
            h.run_steps(3);
        }
    }
    click(&mut h, at);
    h.state().engine.session().markers.iter().map(|m| m.name.clone()).collect()
}

/// Scrolling Memory Locations across row boundaries moves rows steadily without jumping or overlapping.
#[test]
fn scrolling_memory_locations_across_a_row_boundary_does_not_jump() {
    let mut app = SoundApp::new(engine(), None, Services::default());
    for i in 2..=40 {
        app.run("markers.add", json!({"name": format!("Loc {i}"), "at": i * 48_000})).unwrap();
    }
    app.run("window.memory_locations", json!({"value": true})).unwrap();
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 900.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        },
        app,
    );
    h.run_steps(4);
    let deletes: Vec<_> = h.query_all_by_label_contains("Delete marker #").map(|n| n.rect()).collect();
    assert!(deletes.len() >= 4);
    for pair in deletes.windows(2) {
        assert!(pair[1].top() >= pair[0].bottom(), "adjacent delete buttons must not overlap: {pair:?}");
    }
    let row_y = |h: &Harness<'_, SoundApp>, value: &str| {
        h.query_all_by_role_and_label(Role::TextInput, "Name")
            .find(|n| n.value().as_deref() == Some(value))
            .expect("tracked row stays visible")
            .rect()
            .top()
    };
    let hover = h.get_all_by_role_and_label(Role::TextInput, "Name").nth(2).unwrap().rect().center();
    h.event(Event::PointerMoved(hover));
    h.run_steps(2);
    let mut prev = row_y(&h, "Loc 6");
    let mut deltas = Vec::new();
    for _ in 0..10 {
        h.event(Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -5.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: Modifiers::NONE,
        });
        h.run_steps(10);
        let now = row_y(&h, "Loc 6");
        deltas.push(prev - now);
        prev = now;
    }
    for (step, delta) in deltas.iter().enumerate() {
        assert!((*delta - 5.0).abs() < 0.75, "step {step} jumped instead of scrolling 5 pt: deltas={deltas:?}");
    }
}

/// Long selections (e.g. 20+ minutes, or a shorter span at a faster tempo with more bars) keep the Type, Track and
/// action columns aligned across every row.
#[test]
fn memory_locations_columns_stay_aligned_with_a_long_selection() {
    use soundcraft_time::TimeFormat;
    let mut app = SoundApp::new(engine(), None, Services::default());
    app.run("ui.dock", json!({"operation": "open", "panel": "memory"})).unwrap();
    app.run("markers.add", json!({"name": "Short", "kind": "selection", "start": 0, "end": 48_000 * 10})).unwrap();
    app.run("markers.add", json!({"name": "Long", "kind": "selection", "start": 0, "end": 48_000 * 60 * 25})).unwrap();
    let mut h = harness(app);
    for format in [TimeFormat::BarsBeats, TimeFormat::MinSecs, TimeFormat::Timecode, TimeFormat::Samples] {
        h.state_mut().engine.session_mut().edit.main_counter = format;
        h.run_steps(3);
        let edit_x = |label: &str| h.get_by_role_and_label(Role::Button, label).rect().left();
        let x1 = edit_x("Edit #1 Verse");
        let x2 = edit_x("Edit #2 Short");
        let x3 = edit_x("Edit #3 Long");
        assert!((x1 - x2).abs() < 0.5 && (x1 - x3).abs() < 0.5, "{format:?}: action column shifted: Verse={x1}, Short={x2}, Long={x3}");
    }

    // With a tempo change, 120 s at 30 BPM is 15 bars while 100 s at 300 BPM is 125 bars (fewer samples, wider in Bars|Beats).
    let mut app = SoundApp::new(engine(), None, Services::default());
    app.run("ui.dock", json!({"operation": "open", "panel": "memory"})).unwrap();
    app.run("event.tempo", json!({"bpm": 30.0, "at": 0})).unwrap();
    app.run("event.tempo", json!({"bpm": 300.0, "at": 48_000 * 120})).unwrap();
    app.run("markers.add", json!({"name": "Slow", "kind": "selection", "start": 0, "end": 48_000 * 120})).unwrap();
    app.run("markers.add", json!({"name": "Fast", "kind": "selection", "start": 48_000 * 120, "end": 48_000 * 220})).unwrap();
    let mut h = harness(app);
    for format in [TimeFormat::BarsBeats, TimeFormat::MinSecs, TimeFormat::Timecode, TimeFormat::Samples] {
        h.state_mut().engine.session_mut().edit.main_counter = format;
        h.run_steps(3);
        let edit_x = |label: &str| h.get_by_role_and_label(Role::Button, label).rect().left();
        let x1 = edit_x("Edit #1 Verse");
        let x2 = edit_x("Edit #2 Slow");
        let x3 = edit_x("Edit #3 Fast");
        assert!(
            (x1 - x2).abs() < 0.5 && (x1 - x3).abs() < 0.5,
            "{format:?} with tempo change: action column shifted: Verse={x1}, Slow={x2}, Fast={x3}"
        );
    }

    // In 12/8, `22| 11| 000` is wider than `25| 1| 000` (2 beat digits vs 1), and the same applies to Location
    // when an earlier bar has a 2-digit beat while a later bar (or baseline) has a 1-digit beat.
    let mut app = SoundApp::new(engine(), None, Services::default());
    app.run("ui.dock", json!({"operation": "open", "panel": "memory"})).unwrap();
    app.run("event.meter", json!({"numerator": 12, "denominator": 8, "at": 0})).unwrap();
    let (sr, tempo) = {
        let s = app.engine.session();
        (s.sample_rate, s.tempo.clone())
    };
    let bar_ticks = tempo.meter_at_tick(0).ticks_per_bar();
    let beat_ticks = tempo.meter_at_tick(0).ticks_per_beat();
    let at = |bars: i64, beats: i64| tempo.tick_to_samples(bars * bar_ticks + beats * beat_ticks, sr);
    // Selections: 25| 1| 000 (more bars, 1-digit beat) vs 22| 11| 000 (fewer bars, 2-digit beat).
    app.run("markers.add", json!({"name": "LongOneBeat", "kind": "selection", "start": 0, "end": at(25, 1)})).unwrap();
    app.run("markers.add", json!({"name": "WideElevenBeats", "kind": "selection", "start": 0, "end": at(22, 11)})).unwrap();
    // Locations: 1200| 11| 000 (earlier bar, 2-digit beat) vs 1205| 1| 000 (later bar, 1-digit beat).
    app.run("markers.add", json!({"name": "LocElevenBeats", "at": at(1199, 10)})).unwrap();
    app.run("markers.add", json!({"name": "LocOneBeat", "at": at(1204, 0)})).unwrap();
    let mut h = harness(app);
    h.state_mut().engine.session_mut().edit.main_counter = TimeFormat::BarsBeats;
    h.run_steps(3);
    let edit_x = |label: &str| h.get_by_role_and_label(Role::Button, label).rect().left();
    let xs = [
        edit_x("Edit #1 Verse"),
        edit_x("Edit #2 LongOneBeat"),
        edit_x("Edit #3 WideElevenBeats"),
        edit_x("Edit #4 LocElevenBeats"),
        edit_x("Edit #5 LocOneBeat"),
    ];
    for x in &xs[1..] {
        assert!((xs[0] - x).abs() < 0.5, "12/8 BarsBeats: action column shifted: {xs:?}");
    }
}

/// Marker numbers with five or more digits keep the Name and action columns lined up across every row.
#[test]
fn memory_locations_columns_stay_aligned_with_large_marker_numbers() {
    let mut app = SoundApp::new(engine(), None, Services::default());
    app.run("ui.dock", json!({"operation": "open", "panel": "memory"})).unwrap();
    app.run("markers.add", json!({"number": 10_000, "name": "TenK", "at": 48_000 * 2})).unwrap();
    app.run("markers.add", json!({"number": 123_456, "name": "Big", "at": 48_000 * 4})).unwrap();
    let mut h = harness(app);
    h.run_steps(3);
    let name_xs: Vec<f32> = h.query_all_by_role_and_label(Role::TextInput, "Name").map(|n| n.rect().left()).collect();
    assert_eq!(name_xs.len(), 3, "three marker rows shown: {name_xs:?}");
    for x in &name_xs[1..] {
        assert!((name_xs[0] - x).abs() < 0.5, "name column shifted for large marker number: {name_xs:?}");
    }
    let edit_x = |label: &str| h.get_by_role_and_label(Role::Button, label).rect().left();
    let x1 = edit_x("Edit #1 Verse");
    let x2 = edit_x("Edit #10000 TenK");
    let x3 = edit_x("Edit #123456 Big");
    assert!((x1 - x2).abs() < 0.5 && (x1 - x3).abs() < 0.5, "action column shifted: Verse={x1}, TenK={x2}, Big={x3}");
}

/// Deleting a middle memory location from the keyboard keeps focus on the delete button of the location
/// that moves into its slot, rather than dropping focus from the list.
#[test]
fn deleting_a_middle_memory_location_by_keyboard_keeps_focus_on_the_next_delete_button() {
    let mut app = SoundApp::new(engine(), None, Services::default());
    app.run("markers.add", json!({"number": 2, "name": "Chorus", "at": 144_000})).unwrap();
    app.run("markers.add", json!({"number": 3, "name": "Bridge", "at": 192_000})).unwrap();
    app.run("ui.dock", json!({"operation": "open", "panel": "memory"})).unwrap();
    let mut h = harness(app);
    h.get_by_role_and_label(Role::Button, "Delete marker #2 Chorus").focus();
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, "Delete marker #2 Chorus").is_focused());
    press(&mut h, Key::Enter);
    assert_eq!(markers(&h).iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["Verse", "Bridge"]);
    assert!(
        h.get_by_role_and_label(Role::Button, "Delete marker #3 Bridge").is_focused(),
        "focus stays on the delete button of the location that moved into the deleted slot"
    );
}

/// The list is one Tab stop: Tab from its first row leaves it, and Enter on the row the arrows reach recalls that location.
#[test]
fn enter_on_a_memory_location_recalls_it_and_tab_leaves_the_list() {
    let mut app = SoundApp::new(engine(), None, Services::default());
    app.run("markers.add", json!({"number": 2, "name": "Chorus", "at": 144_000})).unwrap();
    app.run("ui.dock", json!({"operation": "open", "panel": "memory"})).unwrap();
    let mut h = harness(app);
    let row = |h: &Harness<'_, SoundApp>, name: &str| h.get_by_role_and_label(Role::ListItem, name).is_focused();
    h.get_by_role_and_label(Role::ListItem, "1 Verse").focus();
    h.run_steps(2);
    press(&mut h, Key::ArrowDown);
    assert!(row(&h, "2 Chorus"), "the arrows walk the rows");
    press(&mut h, Key::Enter);
    assert_eq!(h.state().engine.session().edit.selection.start, 144_000);
    press(&mut h, Key::Tab);
    for name in ["Recall #1 Verse", "Recall #2 Chorus", "Edit #2 Chorus", "Delete marker #2 Chorus"] {
        assert!(!h.get_by_role_and_label(Role::Button, name).is_focused(), "Tab leaves the list, not for {name}");
    }
    assert!(!row(&h, "1 Verse") && !row(&h, "2 Chorus"), "Tab leaves the list");
}

/// Escape takes back what was typed in a name field.
#[test]
fn escape_in_a_memory_location_name_keeps_the_old_name() {
    let mut app = SoundApp::new(engine(), None, Services::default());
    app.run("ui.dock", json!({"operation": "open", "panel": "memory"})).unwrap();
    let mut h = harness(app);
    h.get_by_role_and_label(Role::TextInput, "Name").focus();
    h.run_steps(2);
    h.event(Event::Text("x".into()));
    h.run_steps(2);
    press(&mut h, Key::Escape);
    assert_eq!(markers(&h)[0].name, "Verse");
}

/// Edit clicked while a name is still being typed in its row opens the dialog with that name, so its OK keeps it.
#[test]
fn edit_beside_a_name_still_being_typed_opens_with_that_name() {
    let mut app = SoundApp::new(engine(), None, Services::default());
    app.run("ui.dock", json!({"operation": "open", "panel": "memory"})).unwrap();
    let mut h = harness(app);
    retype(&mut h, "Name", "Bridge");
    let edit = h.get_all_by_role(Role::Button).find(|b| b.accesskit_node().label().is_some_and(|l| l.starts_with("Edit #1"))).unwrap();
    edit.click();
    h.run_steps(3);
    assert!(h.state().dialogs.open.is_some(), "Edit opens the dialog");
    assert_eq!(markers(&h)[0].name, "Bridge", "the name typed in the row is kept");
    click(&mut h, Role::Button, "OK");
    assert_eq!(markers(&h)[0].name, "Bridge", "and the dialog does not put the old one back");
}
