use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_model::TrackId;
use soundcraft_ui_egui::{Services, SoundApp, menus};

type App<'a> = Harness<'a, SoundApp>;

/// The whole app with an audio track, an instrument and a MIDI track, after Event > MIDI Track Offsets.
fn window<'a>() -> (App<'a>, TrackId, TrackId) {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let [_, synth, drums] = [("audio", "Voice"), ("instrument", "Synth"), ("midi", "Drum Machine")].map(|(kind, name)| {
        app.engine.execute("track.new", &json!({"kind": kind, "name": name})).unwrap();
        app.engine.session().tracks.last().unwrap().id
    });
    menus::invoke_menu(&mut app, "event.midi_track_offsets", "Event > MIDI Track Offsets");
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(egui::vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    (h, synth, drums)
}

fn offset(h: &App<'_>, t: TrackId) -> f64 {
    h.state().engine.session().edit.value(&format!("midi.offset.{}", t.0), 0.0)
}

fn type_offset(h: &mut App<'_>, track: &str, text: &str) {
    h.get_by_label(&format!("Offset in samples: {track}")).click();
    h.run_steps(2);
    h.event(egui::Event::Text(text.into()));
    h.run_steps(1);
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
}

/// #1818: the menu item opened nothing, so offsets could only be set by a script.
#[test]
fn the_menu_opens_a_window_that_offsets_one_track() {
    let (mut h, synth, drums) = window();
    assert!(h.query_by_label("Offset in samples: Voice").is_none(), "an audio track plays no MIDI");
    type_offset(&mut h, "Synth", "-480");
    assert_eq!((offset(&h, synth), offset(&h, drums)), (-480.0, 0.0));
    assert!(h.query_by_label("-10.00 ms").is_some(), "480 samples at 48 kHz, in milliseconds");
    h.state_mut().run("event.midi_track_offsets", json!({"track": synth.0, "offset": 0})).unwrap();
    h.run_steps(2);
    assert!(h.query_by_label("-10.00 ms").is_none(), "the window follows a change made elsewhere");
}

#[test]
fn reset_clears_every_offset() {
    let (mut h, synth, drums) = window();
    type_offset(&mut h, "Synth", "-480");
    type_offset(&mut h, "Drum Machine", "960");
    h.get_by_label("Reset All").click();
    h.run_steps(2);
    assert_eq!((offset(&h, synth), offset(&h, drums)), (0.0, 0.0));
}

/// The track gets a dragged offset on release: every change moves where its notes play.
#[test]
fn a_drag_sets_the_offset_once_when_it_is_let_go() {
    use egui::{Event, Modifiers, PointerButton, vec2};
    let (mut h, synth, _) = window();
    let from = h.get_by_label("Offset in samples: Synth").rect().center();
    let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.event(Event::PointerMoved(from));
    h.event(button(from, true));
    h.run_steps(2);
    for x in [15.0, 30.0, 45.0] {
        h.event(Event::PointerMoved(from + vec2(x, 0.0)));
        h.run_steps(1);
    }
    assert_eq!(offset(&h, synth), 0.0, "still dragging");
    h.event(button(from + vec2(45.0, 0.0), false));
    h.run_steps(2);
    assert!(offset(&h, synth) > 0.0);
}

#[test]
fn a_drag_whose_finger_the_system_takes_back_sets_no_offset() {
    use egui::TouchPhase::{Cancel, End, Move, Start};
    let (mut h, synth, _) = window();
    let from = h.get_by_label("Offset in samples: Synth").rect().center();
    let [to, below] = [egui::vec2(60.0, 0.0), egui::vec2(60.0, 300.0)].map(|by| from + by);
    for (phase, pos) in [(Start, from), (Move, to), (Move, to), (Cancel, to), (Start, below), (End, below)] {
        super::midi_panel::finger(&mut h, phase, pos);
        assert_eq!(offset(&h, synth), 0.0, "{phase:?}");
    }
    for (phase, pos) in [(Start, from), (Move, to), (Move, to), (End, to)] {
        super::midi_panel::finger(&mut h, phase, pos);
    }
    assert_ne!(offset(&h, synth), 0.0, "a finger that is lifted sets it");
}

/// Presses the mouse on Synth's field and drags it `x` points to the right, without letting go.
fn drag_synth(h: &mut App<'_>, x: f32) -> egui::Pos2 {
    drag_field(h, "Synth", x)
}

fn drag_field(h: &mut App<'_>, track: &str, x: f32) -> egui::Pos2 {
    let from = h.get_by_label(&format!("Offset in samples: {track}")).rect().center();
    h.event(egui::Event::PointerMoved(from));
    h.event(primary(from, true));
    h.run_steps(2);
    let to = from + egui::vec2(x, 0.0);
    for pos in [from + egui::vec2(x / 2.0, 0.0), to] {
        h.event(egui::Event::PointerMoved(pos));
        h.run_steps(1);
    }
    to
}

fn primary(pos: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE }
}

#[test]
fn escape_drops_a_drag() {
    let (mut h, synth, _) = window();
    let to = drag_synth(&mut h, 60.0);
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert_eq!(offset(&h, synth), 0.0, "Escape keeps the offset");
    h.event(primary(to, false));
    h.run_steps(2);
    assert_eq!(offset(&h, synth), 0.0, "so does letting go after it");
}

#[test]
fn a_drag_of_the_old_session_sets_nothing_in_the_new_one() {
    let (mut h, synth, _) = window();
    let to = drag_synth(&mut h, 60.0);
    h.state_mut().run("session.new", json!({"replace": true})).unwrap();
    for (kind, name) in [("audio", "Voice"), ("instrument", "Synth")] {
        h.state_mut().engine.execute("track.new", &json!({"kind": kind, "name": name})).unwrap();
    }
    assert!(h.state().engine.session().track(synth).is_some(), "the new session reuses the id");
    h.event(primary(to, false));
    h.run_steps(3);
    assert_eq!(offset(&h, synth), 0.0);
}

/// The pointer is still held when the session is replaced: moving it on must not set an offset in the new one.
#[test]
fn a_drag_held_through_a_session_replacement_sets_nothing_when_it_goes_on() {
    let (mut h, synth, _) = window();
    let to = drag_synth(&mut h, 60.0);
    h.state_mut().run("session.new", json!({"replace": true})).unwrap();
    for (kind, name) in [("audio", "Voice"), ("instrument", "Synth")] {
        h.state_mut().engine.execute("track.new", &json!({"kind": kind, "name": name})).unwrap();
    }
    assert!(h.state().engine.session().track(synth).is_some(), "the new session reuses the id");
    for x in [75.0, 90.0] {
        h.event(egui::Event::PointerMoved(to + egui::vec2(x - 60.0, 0.0)));
        h.run_steps(2);
    }
    h.event(primary(to + egui::vec2(30.0, 0.0), false));
    h.run_steps(3);
    assert_eq!(offset(&h, synth), 0.0);
}

/// Undo removes a track and a new one takes its id before the window is drawn again.
#[test]
fn a_drag_of_an_undone_track_sets_nothing_in_the_track_that_takes_its_id() {
    let (mut h, ..) = window();
    h.state_mut().engine.execute("track.new", &json!({"kind": "instrument", "name": "Late"})).unwrap();
    let late = h.state().engine.session().tracks.last().unwrap().id;
    h.run_steps(3);
    let to = drag_field(&mut h, "Late", 60.0);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.state_mut().engine.execute("track.new", &json!({"kind": "instrument", "name": "Late"})).unwrap();
    assert_eq!(h.state().engine.session().tracks.last().unwrap().id, late, "the new track reuses the id");
    for x in [75.0, 90.0] {
        h.event(egui::Event::PointerMoved(to + egui::vec2(x - 60.0, 0.0)));
        h.run_steps(2);
    }
    h.event(primary(to + egui::vec2(30.0, 0.0), false));
    h.run_steps(3);
    assert_eq!(offset(&h, late), 0.0);
}

/// Playback reads a stored offset as it is, so showing it must not change it.
#[test]
fn an_offset_beyond_the_range_stays_until_it_is_edited() {
    let (mut h, synth, _) = window();
    let far = 48_000.0 * 60.0;
    h.state_mut().engine.session_mut().edit.values.insert(format!("midi.offset.{}", synth.0), far);
    h.run_steps(3);
    assert_eq!(offset(&h, synth), far);
}

#[test]
fn arrow_keys_step_a_focused_offset() {
    let (mut h, synth, _) = window();
    h.get_by_label("Offset in samples: Synth").click();
    h.run_steps(2);
    for _ in 0..3 {
        h.key_press(egui::Key::ArrowUp);
        h.run_steps(2);
    }
    assert_eq!(offset(&h, synth), 3.0, "one sample a press");
}

/// A step of the field is one sample whatever else is being dragged: only a drag of the field itself is fast.
#[test]
fn another_widgets_drag_does_not_speed_up_a_step() {
    let (mut h, synth, _) = window();
    h.get_by_label("Offset in samples: Synth").click();
    h.run_steps(2);
    h.ctx.set_dragged_id(egui::Id::unique("another widget"));
    h.key_press(egui::Key::ArrowUp);
    h.run_steps(2);
    assert_eq!(offset(&h, synth), 1.0, "one sample a press");
}

/// Reset All pressed and let go within one frame while a field is being typed in.
#[test]
fn reset_wins_over_a_field_still_being_typed_in() {
    let (mut h, synth, drums) = window();
    type_offset(&mut h, "Synth", "-480");
    h.get_by_label("Offset in samples: Drum Machine").click();
    h.run_steps(2);
    h.event(egui::Event::Text("960".into()));
    h.run_steps(1);
    let reset = h.get_by_label("Reset All").rect().center();
    h.event(egui::Event::PointerMoved(reset));
    h.event(primary(reset, true));
    h.event(primary(reset, false));
    h.run_steps(4);
    assert_eq!((offset(&h, synth), offset(&h, drums)), (0.0, 0.0));
}

#[test]
fn hide_all_floating_windows_closes_it() {
    let (mut h, ..) = window();
    h.state_mut().run("window.hide_floating", json!({})).unwrap();
    h.run_steps(2);
    assert!(h.query_by_label("Reset All").is_none());
}

/// Search's row for the window itself has no menu path: picking it opens the window and never closes an open one.
#[test]
fn the_windows_own_row_opens_it_without_a_menu_path() {
    let (mut h, ..) = window();
    h.state_mut().ui.show_midi_offsets = false;
    for _ in 0..2 {
        menus::invoke_menu(h.state_mut(), "window.midi_track_offsets", "");
        assert!(h.state().ui.show_midi_offsets);
    }
}

/// A menu item that has its own path keeps toggling: Window > UI Customization closes the window it opened.
#[test]
fn a_menu_item_with_its_own_path_still_toggles_its_window() {
    let (mut h, ..) = window();
    let shown = |h: &App<'_>| h.state().extra.show_ui_customization;
    assert!(!shown(&h));
    for expected in [true, false] {
        menus::invoke_menu(h.state_mut(), "window.ui_customization", "Window > UI Customization");
        assert_eq!(shown(&h), expected);
    }
}

#[test]
fn search_opens_the_offsets_window() {
    let (mut h, ..) = window();
    h.state_mut().ui.show_midi_offsets = false;
    h.state_mut().ui.show_search = true;
    h.run_steps(5);
    h.event(egui::Event::Text("MIDI Track Offsets".into()));
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(!h.state().ui.show_search, "Enter picked a row");
    assert!(h.state().ui.show_midi_offsets, "no window opened");
}
