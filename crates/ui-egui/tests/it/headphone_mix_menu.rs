//! "Headphone Mix" in a track's right-click menu, in the Edit and in the Mix window.

use egui::accesskit::Role;
use egui::{Event, Modifiers, PointerButton, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

fn harness(window: MainWindow) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    for (name, kind) in [("Vox", "audio"), ("Bass", "audio"), ("Off", "audio"), ("Sum", "master")] {
        app.run("track.new", json!({"name": name, "kind": kind})).unwrap();
    }
    app.run("track.make_inactive", json!({"tracks": ["Off"]})).unwrap();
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

/// The menu needs an output path besides the main one, then lists it, gives every selected track its send there, and
/// the status line names the track that got none.
#[test]
fn the_track_menu_makes_a_headphone_mix_of_the_selected_tracks() {
    for window in [MainWindow::Edit, MainWindow::Mix] {
        let mut h = harness(window);
        open_menu(&mut h, "Vox");
        assert!(h.get_by_label_contains("Headphone Mix").accesskit_node().is_disabled(), "only the main output");

        h.state_mut().run("setup.io", json!({"action": "create_output", "name": "Singer", "first_channel": 2})).unwrap();
        h.state_mut().run("edit.select", json!({"tracks": ["Vox", "Bass", "Off"]})).unwrap();
        open_menu(&mut h, "Vox");
        h.get_by_label_contains("Headphone Mix").click();
        h.run_steps(3);
        h.get_by_label_contains("Singer").click();
        h.run_steps(3);
        let s = h.state().engine.session();
        let sends = |name: &str| s.track_by_name(name).unwrap().mixer.sends.iter().flatten().filter(|x| x.pre_fader).count();
        assert_eq!((sends("Vox"), sends("Bass"), sends("Off")), (1, 1, 0));
        let status = &h.state().ui.status;
        assert!(status.contains("Singer") && status.contains("Off (the track is inactive)"), "{status}");
    }
    let mut h = harness(MainWindow::Edit);
    open_menu(&mut h, "Sum");
    assert!(h.query_by_label_contains("Headphone Mix").is_none(), "a Master Fader has no sends");
    h.state_mut().run("track.new", json!({"name": "Keys", "kind": "midi"})).unwrap();
    h.run_steps(4);
    open_menu(&mut h, "Keys");
    assert!(h.query_by_label_contains("Headphone Mix").is_none(), "no instrument, no sound");
    h.state_mut().run("mix.instrument", json!({"track": "Keys", "plugin": "subtractive_synth"})).unwrap();
    open_menu(&mut h, "Keys");
    assert!(h.query_by_label_contains("Headphone Mix").is_some(), "a MIDI track with an instrument sounds");
}
