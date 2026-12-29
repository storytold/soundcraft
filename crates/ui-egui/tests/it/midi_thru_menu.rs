//! Options › MIDI Thru is on by default and the Options menu shows its check mark, which follows
//! the option.
use egui::accesskit::{Role, Toggled};
use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

fn harness() -> Harness<'static, SoundApp> {
    let app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1400.0)).build_ui_state(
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

/// The Options menu's MIDI Thru item, when the menu is open: a check item while the option is on,
/// a plain item while it is off.
fn item(h: &Harness<'_, SoundApp>) -> Option<(Role, Option<Toggled>)> {
    h.query_all_by_label("MIDI Thru")
        .map(|n| (n.accesskit_node().role(), n.accesskit_node().toggled()))
        .find(|(role, _)| matches!(role, Role::MenuItem | Role::MenuItemCheckBox))
}

/// Open the Options menu, unless it is still open, and say whether its MIDI Thru item is checked.
fn checked(h: &mut Harness<'_, SoundApp>) -> bool {
    if item(h).is_none() {
        h.get_by_role_and_label(Role::MenuItem, "Options").click();
        h.run_steps(4);
    }
    let (role, toggled) = item(h).expect("the Options menu lists MIDI Thru");
    let on = role == Role::MenuItemCheckBox && toggled == Some(Toggled::True);
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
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
