//! The I/O menus read the modifiers held on the click: Alt sets every track, and with Cmd (Ctrl)
//! as well the hardware inputs count up from the clicked track (#570).

use egui::accesskit::{Live, Role};
use egui::{Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_model::Route;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

fn harness() -> Harness<'static, SoundApp> {
    let mut engine = soundcraft_engine::Engine::default();
    for (name, format) in [("Vox", "mono"), ("Gtr", "stereo"), ("Bass", "mono")] {
        engine.execute("track.new", &json!({"name": name, "format": format})).unwrap();
    }
    let mut app = SoundApp::new(engine, None, Services::default());
    app.ui.window = MainWindow::Mix;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

fn pick(h: &mut Harness<SoundApp>, menu: &str, choice: &str, modifiers: Modifiers) {
    h.get_by_label(menu).click();
    h.run_steps(3);
    h.get_by_label(choice).click_modifiers(modifiers);
    h.run_steps(3);
}

fn inputs(h: &Harness<SoundApp>) -> Vec<Route> {
    h.state().engine.session().tracks.iter().map(|t| t.mixer.input.clone()).collect()
}

#[test]
fn alt_click_routes_every_track_and_cmd_alt_counts_the_inputs_up() {
    let mut h = harness();
    pick(&mut h, "Input for Vox", "In 2", Modifiers::NONE);
    assert_eq!(inputs(&h)[0], Route::Hardware("In 2".into()));
    assert_ne!(inputs(&h)[1], Route::Hardware("In 2".into()), "a plain click sets the clicked track only");

    pick(&mut h, "Input for Gtr", "In 3-4", Modifiers::ALT | Modifiers::COMMAND);
    assert_eq!(inputs(&h), ["In 2", "In 3-4", "In 5"].map(|n| Route::Hardware(n.into())), "from the clicked track, two for a stereo one");
    assert_eq!(h.state().ui.status, "Set the input of 2 tracks: In 3-4 to In 5");

    pick(&mut h, "Output for Bass", "no output", Modifiers::ALT);
    assert!(h.state().engine.session().tracks.iter().all(|t| t.mixer.output == Route::None), "Alt sets every track");
}

/// A track out of view takes no number, so the next track in view gets the next input. Without counting, Alt reaches it.
#[test]
fn inputs_count_up_past_a_track_out_of_view() {
    let mut h = harness();
    let gtr = h.state().engine.session().track_by_name("Gtr").unwrap().id;
    let before = inputs(&h)[1].clone();
    h.state_mut().run("track.hide", json!({"tracks": [gtr.0], "hidden": true})).unwrap();
    h.run_steps(3);
    pick(&mut h, "Input for Vox", "In 1", Modifiers::ALT | Modifiers::COMMAND);
    assert_eq!(inputs(&h), [Route::Hardware("In 1".into()), before, Route::Hardware("In 2".into())]);
    assert_eq!(h.state().ui.status, "Set the input of 2 tracks: In 1 to In 2; 1 skipped: hidden or in a closed folder");

    pick(&mut h, "Input for Vox", "In 5", Modifiers::ALT);
    assert_eq!(inputs(&h), vec![Route::Hardware("In 5".into()); 3], "the same input for all goes to every track");

    h.state_mut().run("track.hide", json!({"tracks": [gtr.0], "hidden": false})).unwrap();
    h.state_mut().run("track.move_to_new_folder", json!({"tracks": ["Gtr"], "name": "Band"})).unwrap();
    h.state_mut().run("track.folder_toggle", json!({"track": "Band", "open": false})).unwrap();
    h.run_steps(3);
    pick(&mut h, "Input for Vox", "In 3", Modifiers::ALT | Modifiers::COMMAND);
    let input = |name: &str| h.state().engine.session().track_by_name(name).unwrap().mixer.input.clone();
    assert_eq!([input("Vox"), input("Gtr"), input("Bass")], ["In 3", "In 5", "In 4"].map(|n| Route::Hardware(n.into())));
}

/// The search field picks with Enter, and the keys held then count as they do on a click.
#[test]
fn enter_in_the_search_field_reads_the_same_keys_and_undoes_in_one_step() {
    let mut h = harness();
    let before = inputs(&h);
    h.get_by_label("Input for Bass").click();
    h.run_steps(3);
    h.event(egui::Event::Text("In 7".into()));
    h.run_steps(3);
    h.key_press_modifiers(Modifiers::ALT, egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(inputs(&h), vec![Route::Hardware("In 7".into()); 3]);
    assert_eq!(h.state().ui.status, "Set the input of 3 tracks");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(inputs(&h), before);
}

/// Alt+Shift reaches the selected tracks, and a screen reader hears what the status line says.
#[test]
fn alt_shift_click_routes_the_selected_tracks_and_says_so() {
    let mut h = harness();
    let vox = h.state().engine.session().track_by_name("Vox").unwrap().id;
    h.state_mut().engine.session_mut().edit.selected_tracks = vec![vox];
    h.run_steps(2);
    let gtr = inputs(&h)[1].clone();
    pick(&mut h, "Input for Bass", "In 8", Modifiers::ALT | Modifiers::SHIFT);
    assert_eq!(inputs(&h), [Route::Hardware("In 8".into()), gtr, Route::Hardware("In 8".into())]);
    let status = h.state().ui.status.clone();
    assert_eq!(status, "Set the input of 2 tracks");
    let spoken = h
        .query_all_by_role(Role::Status)
        .any(|n| n.accesskit_node().label().is_some_and(|l| l == status) && n.accesskit_node().live() == Live::Polite);
    assert!(spoken, "the summary is not in a polite live region");
}
