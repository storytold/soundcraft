//! #651: the Tracks and Groups lists publish their rows to AccessKit, by name, so screen readers
//! can read them and tests can reach them by label instead of by geometry.

use egui::accesskit::{Role, Toggled};
use egui::{Event, Key, Modifiers, Shape, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_model::{ChannelFormat, Clip, Session, SourceId, TrackKind};
use soundcraft_ui_egui::{Services, SoundApp, localization, panels};

#[test]
fn the_focused_clip_filter_announces_its_name_and_search_text() {
    let mut session = Session::default();
    let track = session.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let kick = Clip::audio(session.new_clip_id(), "Granite Kick", SourceId(1), 0, 0, 100);
    let snare = Clip::audio(session.new_clip_id(), "Silver Snare", SourceId(1), 0, 100, 100);
    session.track_mut(track).unwrap().playlist_mut().unwrap().clips.extend([kick, snare]);
    let app = SoundApp::new(soundcraft_engine::Engine::new(session), None, Services::default());
    let mut h = Harness::builder()
        .with_context_setup(|ctx| {
            soundcraft_ui_egui::framework::install_headless(ctx);
            soundcraft_ui_egui::fonts::install(ctx, false);
        })
        .with_size(vec2(420.0, 300.0))
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                let _language = localization::enter(localization::Language::French);
                let _ = ui.button("Before clips");
                panels::clip_list(app, ui);
            },
            app,
        );
    h.run_steps(3);
    let paints = |h: &Harness<'_, SoundApp>, label: &str| {
        h.output().shapes.iter().any(|shape| matches!(&shape.shape, Shape::Text(text) if text.galley.text() == label))
    };
    assert!(paints(&h, "🔍 Rechercher des clips"), "the empty field keeps its existing hint");
    assert!(paints(&h, "Granite Kick") && paints(&h, "Silver Snare"), "both clips start visible");

    h.get_by_role_and_label(Role::Button, "Before clips").focus();
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, "Before clips").is_focused());
    // The first Tab stops at the list's Keyboard Focus button.
    for _ in 0..2 {
        h.key_press_modifiers(Modifiers::NONE, Key::Tab);
        h.run_steps(2);
    }
    let field = h.get_by_role_and_label(Role::TextInput, "Rechercher des clips");
    assert!(field.is_focused(), "Tab reaches the named text field");
    assert!(field.value().unwrap_or_default().is_empty(), "the hint is not the field's value");

    h.event(Event::Text("KICK".into()));
    h.run_steps(2);
    let field = h.get_by_role_and_label(Role::TextInput, "Rechercher des clips");
    assert!(field.is_focused());
    assert_eq!(field.value().as_deref(), Some("KICK"));
    assert!(paints(&h, "Granite Kick") && !paints(&h, "Silver Snare"), "the typed value still filters by clip name");

    for _ in 0..2 {
        h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
        h.run_steps(2);
    }
    assert!(h.get_by_role_and_label(Role::Button, "Before clips").is_focused(), "Shift+Tab leaves the field");
}

fn harness() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let first = app.engine.session().tracks.first().map(|t| t.id.0).unwrap_or_default();
    app.run("track.group", json!({"name": "Rhythm", "tracks": [first]})).unwrap();
    app.engine.session_mut().edit.selected_tracks.clear();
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

#[test]
fn tracks_list_rows_are_named_and_report_their_selection() {
    let mut h = harness();
    let tracks: Vec<(u64, String)> = h.state().engine.session().tracks.iter().map(|t| (t.id.0, t.name.clone())).collect();
    assert!(tracks.len() >= 2);
    for (_, name) in &tracks {
        assert_eq!(h.get_by_role_and_label(Role::Button, name).accesskit_node().toggled(), Some(Toggled::False), "{name}");
    }
    let (id, name) = &tracks[1];
    h.get_by_role_and_label(Role::Button, name).click();
    h.run_steps(2);
    assert_eq!(h.state().engine.session().edit.selected_tracks.iter().map(|t| t.0).collect::<Vec<_>>(), vec![*id]);
    assert_eq!(h.get_by_role_and_label(Role::Button, name).accesskit_node().toggled(), Some(Toggled::True));
}

#[test]
fn groups_list_rows_are_named_and_report_whether_the_group_is_active() {
    let mut h = harness();
    h.get_by_label("<ALL>");
    assert_eq!(h.get_by_role_and_label(Role::CheckBox, "Rhythm").accesskit_node().toggled(), Some(Toggled::True));
    h.get_by_role_and_label(Role::CheckBox, "Rhythm").click();
    h.run_steps(2);
    assert!(h.state().engine.session().groups.iter().all(|g| !g.active));
    assert_eq!(h.get_by_role_and_label(Role::CheckBox, "Rhythm").accesskit_node().toggled(), Some(Toggled::False));
}

#[test]
fn a_focused_group_row_suspends_and_resumes_its_group_from_the_keyboard() {
    let mut h = harness();
    let active = |h: &Harness<'static, SoundApp>| h.state().engine.session().groups.iter().any(|g| g.active);
    assert!(active(&h));
    for (key, want) in [(egui::Key::Enter, false), (egui::Key::Space, true)] {
        h.get_by_role_and_label(Role::CheckBox, "Rhythm").focus();
        h.run_steps(2);
        h.key_press(key);
        h.run_steps(2);
        assert_eq!(active(&h), want, "{key:?}");
        let row = h.get_by_role_and_label(Role::CheckBox, "Rhythm");
        assert_eq!(row.accesskit_node().toggled(), Some(if want { Toggled::True } else { Toggled::False }), "{key:?}");
        assert!(row.accesskit_node().is_focused(), "{key:?}: focus stays on the row");
        assert!(ringed(&h, row.rect()), "{key:?}: the focused row shows a focus ring");
        assert!(!h.state().engine.transport.playing, "{key:?} on the row is for the row, not the transport");
    }
}

/// Whether this frame painted the selected-row fill under the centre of `row`.
fn highlighted(h: &Harness<'static, SoundApp>, row: egui::Rect) -> bool {
    fn walk(shape: &egui::Shape, fill: egui::Color32, at: egui::Pos2) -> bool {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().any(|s| walk(s, fill, at)),
            egui::Shape::Rect(r) => r.fill == fill && r.rect.contains(at),
            _ => false,
        }
    }
    let fill = soundcraft_ui_egui::theme::Tokens::current().row_selected;
    h.output().shapes.iter().any(|s| walk(&s.shape, fill, row.center()))
}

/// Whether this frame outlined `row` in the text colour, the Groups list's focus ring.
fn ringed(h: &Harness<'static, SoundApp>, row: egui::Rect) -> bool {
    fn walk(shape: &egui::Shape, ink: egui::Color32, row: egui::Rect) -> bool {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().any(|s| walk(s, ink, row)),
            egui::Shape::Rect(r) => {
                r.stroke.color == ink && r.stroke.width > 0.0 && r.rect.contains_rect(row.shrink(1.0)) && row.contains_rect(r.rect)
            }
            _ => false,
        }
    }
    let ink = soundcraft_ui_egui::theme::Tokens::current().text;
    h.output().shapes.iter().any(|s| walk(&s.shape, ink, row))
}

#[test]
fn an_active_group_row_is_highlighted_like_a_selected_row_until_it_is_suspended() {
    let mut h = harness();
    let row = h.get_by_role_and_label(Role::CheckBox, "Rhythm").rect();
    assert!(highlighted(&h, row), "the active group's row is highlighted");
    h.get_by_role_and_label(Role::CheckBox, "Rhythm").click();
    h.run_steps(2);
    assert!(h.state().engine.session().groups.iter().all(|g| !g.active));
    assert!(!highlighted(&h, row), "the suspended group's row is not");
    h.get_by_role_and_label(Role::CheckBox, "Rhythm").click();
    h.run_steps(2);
    assert!(highlighted(&h, row), "turned back on, it is highlighted again");
}

fn search_box<'a>(h: &'a Harness<'static, SoundApp>, name: &'a str) -> egui_kittest::Node<'a> {
    h.get_by_role_and_label(Role::TextInput, name)
}

fn type_in(h: &mut Harness<'static, SoundApp>, name: &str, text: &str) {
    search_box(h, name).focus();
    h.run_steps(2);
    h.event(Event::Text(text.into()));
    h.run_steps(2);
}

/// The rows of a list on screen, by the role its rows have.
fn listed(h: &Harness<'static, SoundApp>, role: Role, names: &[&str]) -> Vec<String> {
    names.iter().filter(|n| h.query_all_by_label(n).any(|w| w.accesskit_node().role() == role)).map(ToString::to_string).collect()
}

/// #3016: the box over the Tracks list keeps the rows whose names hold the text, those in closed folders too, and
/// changes nothing else.
#[test]
fn the_tracks_search_filters_only_its_list_and_works_from_the_keyboard() {
    let mut h = harness();
    let app = h.state_mut();
    let folder = app.run("track.new", json!({"kind": "folder", "name": "Drums"})).unwrap();
    let folder = folder["tracks"][0].as_u64().or_else(|| folder["track"].as_u64()).unwrap_or_else(|| panic!("{folder}"));
    let s = app.engine.session_mut();
    let id = |s: &Session, name: &str| s.tracks.iter().find(|t| t.name == name).unwrap().id;
    let snare = id(s, "Snare");
    s.track_mut(snare).unwrap().folder = Some(soundcraft_model::TrackId(folder));
    s.track_mut(soundcraft_model::TrackId(folder)).unwrap().folder_open = false;
    s.edit.selected_tracks.clear();
    h.run_steps(3);
    let list = ["Kick", "Snare", "Hats", "Bass", "Pad"];
    let before = h.state().engine.session().clone();
    let undo = h.state().engine.undo_history().len();
    let lanes = h.state().edit_layout.rows.len();
    type_in(&mut h, "Find tracks", "A");
    assert_eq!(listed(&h, Role::Button, &list), ["Snare", "Hats", "Bass", "Pad"], "in the closed folder too");
    h.event(Event::Text("s".into()));
    h.run_steps(2);
    assert_eq!(listed(&h, Role::Button, &list), ["Bass"]);
    assert_eq!(h.state().edit_layout.rows.len(), lanes, "the Edit window keeps its tracks");
    assert_eq!(*h.state().engine.session(), before);
    assert_eq!(h.state().engine.undo_history().len(), undo);
    // Down goes into the results.
    h.key_press(Key::ArrowDown);
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, "Bass").is_focused());
    // Escape clears the box.
    search_box(&h, "Find tracks").focus();
    h.run_steps(2);
    // Handed to one step as it is: the announcement is gone after the next one.
    h.input_mut().events.push(Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.step();
    let rows = h.state().engine.session().tracks.len() - 1;
    let said = h.query_by_label(&format!("Matching tracks: {rows}")).is_some();
    h.run_steps(2);
    assert!(said, "how many rows are back is said too");
    assert!(search_box(&h, "Find tracks").value().unwrap_or_default().is_empty());
    assert_eq!(listed(&h, Role::Button, &list).len(), 4, "every row but the one in the closed folder");
    // Enter selects the first result; nothing found says so and selects nothing.
    type_in(&mut h, "Find tracks", "zz");
    assert!(h.query_by_label("No tracks match").is_some());
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert!(h.state().engine.session().edit.selected_tracks.is_empty());
    search_box(&h, "Find tracks").focus();
    h.run_steps(2);
    h.key_press(Key::Escape);
    h.run_steps(2);
    type_in(&mut h, "Find tracks", "ha");
    h.key_press(Key::Enter);
    h.run_steps(2);
    let hats = id(h.state().engine.session(), "Hats");
    assert_eq!(h.state().engine.session().edit.selected_tracks, [hats]);
}

#[test]
fn the_groups_search_filters_and_enter_selects_the_groups_tracks() {
    let mut h = harness();
    let ids: Vec<u64> = h.state().engine.session().tracks.iter().take(3).map(|t| t.id.0).collect();
    h.state_mut().run("track.group", json!({"name": "Strings", "tracks": ids[1..3]})).unwrap();
    h.state_mut().engine.session_mut().edit.selected_tracks.clear();
    h.run_steps(3);
    type_in(&mut h, "Find groups", "STR");
    assert_eq!(listed(&h, Role::CheckBox, &["Rhythm", "Strings"]), ["Strings"]);
    h.key_press(Key::Enter);
    h.run_steps(2);
    let s = h.state().engine.session();
    assert_eq!(s.edit.selected_tracks.iter().map(|t| t.0).collect::<Vec<_>>(), ids[1..3]);
    assert!(s.groups.iter().all(|g| g.active), "Enter in the box turns no group off");
}

/// Down goes to the row right under the box, and brings it into view when the list is scrolled.
#[test]
fn down_from_a_list_search_goes_to_the_first_row_in_view() {
    let mut h = harness();
    for i in 0..60 {
        h.state_mut().run("track.new", json!({"kind": "audio", "name": format!("More {i}")})).unwrap();
    }
    h.run_steps(3);
    let list = h.get_by_role_and_label(Role::Button, "Kick").rect();
    h.hover_at(list.center());
    h.event(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -400.0),
        modifiers: Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
    });
    h.run_steps(20);
    let kick = |h: &Harness<'static, SoundApp>| h.query_by_role_and_label(Role::Button, "Kick").map(|n| n.rect().center().y);
    assert!(kick(&h).is_none_or(|y| y < list.min.y - 50.0), "scrolled: {:?}", kick(&h));
    search_box(&h, "Find tracks").focus();
    h.run_steps(2);
    // With Shift it is the text field's own.
    h.key_press_modifiers(Modifiers::SHIFT, Key::ArrowDown);
    h.run_steps(2);
    assert!(search_box(&h, "Find tracks").is_focused());
    h.key_press(Key::ArrowDown);
    h.run_steps(20);
    assert!(h.get_by_role_and_label(Role::Button, "Kick").is_focused());
    assert!(kick(&h).is_some_and(|y| y > search_box(&h, "Find tracks").rect().max.y), "in view: {:?}", kick(&h));
    // The Groups list begins with a row of its own.
    search_box(&h, "Find groups").focus();
    h.run_steps(2);
    h.key_press(Key::ArrowDown);
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, "<ALL>").is_focused());
}

/// Enter and Escape in one go with a click or Shift+Tab away from the box are its own only ahead of it.
#[test]
fn keys_after_leaving_a_list_search_do_nothing_in_it() {
    let key = |key, modifiers| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    // Shift+Tab goes off the list; after it, Escape is not tried: egui drops the focus on that key before anything is drawn.
    for (last, first, click) in
        [(Key::Enter, false, true), (Key::Escape, false, true), (Key::Enter, true, true), (Key::Escape, true, true), (Key::Enter, false, false)]
    {
        let mut h = harness();
        h.state_mut().engine.session_mut().edit.selected_tracks.clear();
        type_in(&mut h, "Find tracks", "ha");
        // The list's heading, where a press selects nothing.
        let pos = search_box(&h, "Find tracks").rect().left_top() - egui::vec2(0.0, 12.0);
        let button = |pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        let mut events = if click { vec![Event::PointerMoved(pos), button(true), button(false)] } else { vec![key(Key::Tab, Modifiers::SHIFT)] };
        let at = if first { 0 } else { events.len() };
        events.insert(at, key(last, Modifiers::NONE));
        h.input_mut().events.extend(events);
        h.run_steps(4);
        let selected = !h.state().engine.session().edit.selected_tracks.is_empty();
        let cleared = search_box(&h, "Find tracks").value().unwrap_or_default().is_empty();
        assert_eq!((selected, cleared), (first && last == Key::Enter, first && last == Key::Escape), "{last:?}, first: {first}, click: {click}");
    }
}
