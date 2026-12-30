//! Options › MIDI Thru is on by default and the Options menu shows its check mark, which follows
//! the option.
use egui::accesskit::Toggled;
use egui::{Event, Modifiers, PointerButton, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

fn harness() -> Harness<'static, SoundApp> {
    let app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless_linux).with_size(vec2(1600.0, 1400.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

fn step(h: &mut Harness<'_, SoundApp>) {
    let mut raw = std::mem::take(h.input_mut());
    let ctx = h.ctx.clone();
    h.state_mut().raw_input_hook(&ctx, &mut raw);
    h.state_mut().before_input(&ctx, &raw);
    *h.input_mut() = raw;
    h.step();
}

/// Open the Options menu and read the checked state exposed by the shared menu bar.
fn checked(h: &mut Harness<'_, SoundApp>) -> bool {
    let at = h.get_by_label("Options").rect().center();
    h.event(Event::PointerMoved(at));
    step(h);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        step(h);
    }
    for _ in 0..4 {
        step(h);
    }
    let on = h.get_by_label("MIDI Thru").accesskit_node().toggled() == Some(Toggled::True);
    h.key_press(egui::Key::Escape);
    for _ in 0..4 {
        step(h);
    }
    on
}

#[test]
fn the_options_menu_shows_whether_midi_thru_is_on() {
    let mut h = harness();
    assert!(soundcraft_mix::midi_thru_enabled(h.state().engine.session()), "on by default");
    assert!(checked(&mut h));
    h.state_mut().run("options.midi_thru", json!({})).unwrap();
    assert!(!soundcraft_mix::midi_thru_enabled(h.state().engine.session()));
    assert!(!checked(&mut h));
    h.state_mut().run("options.midi_thru", json!({})).unwrap();
    assert!(checked(&mut h));
}
