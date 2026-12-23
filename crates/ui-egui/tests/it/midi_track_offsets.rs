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
