//! "Assign to VCA" in a track's right-click menu, in the Edit and in the Mix window.

use egui::accesskit::{Role, Toggled};
use egui::{Event, Modifiers, PointerButton, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

/// Two audio tracks, a VCA Master and a Master Fader.
fn harness(window: MainWindow) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    for (name, kind) in [("Voice A", "audio"), ("Voice B", "audio"), ("Voices", "vca"), ("Sum", "master")] {
        app.run("track.new", json!({"name": name, "kind": kind})).unwrap();
    }
    app.ui.window = window;
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1400.0, 900.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

fn open_menu(h: &mut Harness<SoundApp>, track: &str) {
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    let id = h.state().engine.session().track_by_name(track).unwrap().id;
    let at = if h.state().ui.window == MainWindow::Edit {
        let (_, row) = h.state().edit_layout.rows.iter().find(|(track, _)| *track == id.0).unwrap();
        pos2(row[0] + 60.0, row[1] + 10.0)
    } else {
        // The plate under the strip, not the row of the track list.
        let label = format!("{track} track name");
        let plates = h.query_all_by_role(Role::Button).filter(|n| n.accesskit_node().label().as_deref() == Some(label.as_str())).map(|n| n.rect());
        plates.max_by(|a, b| a.min.y.total_cmp(&b.min.y)).unwrap().center()
    };
    h.hover_at(at);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: at, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
    }
    h.run_steps(3);
    assert!(h.query_by_label("Scroll Into View").is_some(), "the menu of {track} is open");
}

/// An item of the open submenu: the one in the column that "None" heads, as other controls have a track's name too.
fn item<'h>(h: &'h Harness<'_, SoundApp>, name: &str) -> egui_kittest::Node<'h> {
    let none = h.get_by_role_and_label(Role::Button, "None").rect();
    let in_column = |n: &egui_kittest::Node<'_>| n.rect().min.x == none.min.x && n.rect().min.y >= none.min.y;
    h.query_all_by_role(Role::Button).find(|n| n.accesskit_node().label().as_deref() == Some(name) && in_column(n)).unwrap()
}

/// Opens the submenu and gives the state of its items: "None", then the VCA Master.
fn choices(h: &mut Harness<SoundApp>, track: &str) -> [Option<Toggled>; 2] {
    open_menu(h, track);
    h.get_by_label_contains("Assign to VCA").click();
    h.run_steps(3);
    ["None", "Voices"].map(|name| item(h, name).accesskit_node().toggled())
}

fn assigned(h: &Harness<SoundApp>) -> Vec<String> {
    let s = h.state().engine.session();
    let vca = s.track_by_name("Voices").unwrap().id.0;
    s.tracks.iter().filter(|t| t.mixer.vca == Some(vca)).map(|t| t.name.clone()).collect()
}

#[test]
fn the_track_menu_assigns_the_selected_tracks_to_a_vca() {
    for window in [MainWindow::Edit, MainWindow::Mix] {
        let mut h = harness(window);
        h.state_mut().run("edit.select", json!({"tracks": ["Voice A", "Voice B", "Sum"]})).unwrap();
        assert_eq!(choices(&mut h, "Voice A"), [Some(Toggled::True), Some(Toggled::False)]);
        item(&h, "Voices").click();
        h.run_steps(3);
        assert_eq!(assigned(&h), ["Voice A", "Voice B"]);
        assert_eq!(choices(&mut h, "Voice B"), [Some(Toggled::False), Some(Toggled::True)]);

        h.state_mut().run("track.vca", json!({"tracks": ["Voice B"], "vca": null})).unwrap();
        assert_eq!(choices(&mut h, "Voice A"), [Some(Toggled::False), Some(Toggled::False)], "the selected tracks differ");
        item(&h, "None").click();
        h.run_steps(3);
        assert!(assigned(&h).is_empty());

        // Going back to None reaches every selected track, too.
        assert_eq!(choices(&mut h, "Voice A"), [Some(Toggled::True), Some(Toggled::False)]);
        item(&h, "Voices").click();
        h.run_steps(3);
        assert_eq!(assigned(&h), ["Voice A", "Voice B"]);
        assert_eq!(choices(&mut h, "Voice A"), [Some(Toggled::False), Some(Toggled::True)]);
        item(&h, "None").click();
        h.run_steps(3);
        assert!(assigned(&h).is_empty(), "None applies to every selected track");

        h.state_mut().run("edit.select", json!({"tracks": ["Voice A"]})).unwrap();
        assert_eq!(choices(&mut h, "Voice B"), [Some(Toggled::True), Some(Toggled::False)]);
        item(&h, "Voices").click();
        h.run_steps(3);
        assert_eq!(assigned(&h), ["Voice B"], "a track that is not selected is assigned alone");
        assert_eq!(choices(&mut h, "Voice A"), [Some(Toggled::True), Some(Toggled::False)], "each track shows its own");
    }
}

#[test]
fn a_track_whose_vca_was_deleted_is_marked_none() {
    let mut h = harness(MainWindow::Edit);
    h.state_mut().run("track.new", json!({"name": "Old", "kind": "vca"})).unwrap();
    h.state_mut().run("track.vca", json!({"tracks": ["Voice A"], "vca": "Old"})).unwrap();
    h.state_mut().run("track.delete", json!({"tracks": ["Old"]})).unwrap();
    assert_eq!(choices(&mut h, "Voice A"), [Some(Toggled::True), Some(Toggled::False)]);
}

/// The mixer asks no VCA for a Master Fader or another VCA, so their menus don't offer one.
#[test]
fn the_track_menu_offers_a_vca_only_where_it_does_something() {
    let mut h = harness(MainWindow::Mix);
    for track in ["Sum", "Voices"] {
        open_menu(&mut h, track);
        assert!(h.query_by_label_contains("Assign to VCA").is_none(), "{track}");
    }
    h.state_mut().run("track.delete", json!({"tracks": ["Voices"]})).unwrap();
    open_menu(&mut h, "Voice A");
    assert!(h.query_by_label_contains("Assign to VCA").is_none(), "no VCA Master");
}

/// The Mix window shows no Video track, so only the Edit window can tell that a Video track is left out.
#[test]
fn the_edit_window_offers_no_vca_for_a_video_track() {
    let mut h = harness(MainWindow::Edit);
    h.state_mut().run("track.new", json!({"name": "Picture", "kind": "video"})).unwrap();
    h.run_steps(4);
    open_menu(&mut h, "Picture");
    assert!(h.query_by_label_contains("Assign to VCA").is_none(), "Picture");
    open_menu(&mut h, "Voice A");
    assert!(h.query_by_label_contains("Assign to VCA").is_some(), "an audio track still has it");
}
