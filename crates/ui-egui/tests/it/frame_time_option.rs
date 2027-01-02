//! The status bar's frame-time readout is a debug option: off by default, turned on by a named checkbox in
//! Window › System Usage, or by `ui.set {"show_frame_time": true}`.

use egui::accesskit::{Role, Toggled};
use egui::vec2;
use egui_kittest::{Harness, kittest::NodeT, kittest::Queryable};
use soundcraft_ui_egui::{Services, SoundApp};

const LABEL: &str = "Show frame time in the status bar";

#[test]
fn the_frame_time_readout_is_off_until_its_checkbox_turns_it_on() {
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    assert!(!h.state().ui.show_frame_time, "the readout starts off");
    h.state_mut().ui.show_system_usage = true;
    h.run_steps(3);
    let toggled = |h: &Harness<'_, SoundApp>| h.get_by_role_and_label(Role::CheckBox, LABEL).accesskit_node().toggled();
    assert_eq!(toggled(&h), Some(Toggled::False), "System Usage offers the readout as an unchecked checkbox");
    h.get_by_role_and_label(Role::CheckBox, LABEL).click();
    h.run_steps(3);
    assert!(h.state().ui.show_frame_time, "checking it turns the readout on");
    assert_eq!(toggled(&h), Some(Toggled::True), "and the checkbox reads as checked");
    // Outside a dialog there is no default button that Enter could press in its place.
    h.get_by_role_and_label(Role::CheckBox, LABEL).focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(!h.state().ui.show_frame_time, "Enter on the focused checkbox clears it");
    assert!(!h.state().engine.transport.playing, "and does not play the song");
}
