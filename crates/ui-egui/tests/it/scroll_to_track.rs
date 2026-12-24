//! Track > Scroll to Track: asks for a track, then selects it and scrolls it into view.

use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp, menus};

/// Twenty tracks, more than fit in the window, with the dialog open. The third one is called "Take 15".
fn dialog() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    for i in 1..=20 {
        let name = if i == 3 { "Take 15".into() } else { format!("T{i:02}") };
        app.run("track.new", json!({"name": name})).unwrap();
    }
    menus::invoke_menu(&mut app, "track.scroll_to", "Track > Scroll to Track...");
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, 900.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        },
        app,
    );
    h.run_steps(4);
    h
}

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.key_press_modifiers(Modifiers::NONE, key);
    h.run_steps(3);
}

fn selected(h: &Harness<'_, SoundApp>) -> Vec<String> {
    let s = h.state().engine.session();
    s.edit.selected_tracks.iter().filter_map(|t| s.track(*t)).map(|t| t.name.clone()).collect()
}

#[test]
fn typing_a_name_or_number_and_enter_goes_to_the_track() {
    // "15" is a track's number and part of another one's name: the number comes first, Down goes to the next match.
    for (text, down, track) in [("t18", false, "T18"), ("15", false, "T15"), ("15", true, "Take 15")] {
        let mut h = dialog();
        h.event(Event::Text(text.into()));
        h.run_steps(2);
        if down {
            press(&mut h, Key::ArrowDown);
        }
        press(&mut h, Key::Enter);
        assert_eq!(selected(&h), [track], "{text}");
        let id = h.state().engine.session().track_by_name(track).unwrap().id.0;
        let layout = &h.state().edit_layout;
        let row = layout.rows.iter().find(|(t, _)| *t == id).unwrap().1;
        let [_, top, _, bottom] = layout.timeline;
        assert!(row[1] >= top && row[3] <= bottom, "{track} is in view: {row:?} in {top} to {bottom}");
        assert!(h.state().dialogs.open.is_none(), "the dialog closed");
    }
}

#[test]
fn text_that_no_track_matches_leaves_everything_as_it_was() {
    let mut h = dialog();
    let (before, scroll) = (selected(&h), h.state().edit_layout.scroll_y);
    h.event(Event::Text("bagpipe".into()));
    h.run_steps(2);
    press(&mut h, Key::Enter);
    h.get_by_label("No track matches.");
    assert_eq!((selected(&h), h.state().edit_layout.scroll_y), (before, scroll));
}
