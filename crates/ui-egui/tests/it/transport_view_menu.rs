//! The two Transport menus and View > Transport share the same saved view flags.

use egui::accesskit::{Role, Toggled};
use egui::{Event, Key, Modifiers, PointerButton, Pos2, pos2, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

const VIEWS: [(&str, &str); 4] = [
    ("Counters", "view.transport.counters"),
    ("MIDI Controls", "view.transport.midi_controls"),
    ("Output Meters", "view.transport.output_meters"),
    ("Expanded", "view.transport.expanded"),
];

fn click(h: &mut Harness<'_, SoundApp>, pos: Pos2, button: PointerButton) {
    h.hover_at(pos);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE });
    }
    h.run_steps(4);
}

fn choose(h: &mut Harness<'_, SoundApp>, label: &str, role: Role) {
    let at = h.get_by_role_and_label(role, label).rect().center();
    click(h, at, PointerButton::Primary);
}

fn show_menu(h: &mut Harness<'_, SoundApp>) {
    choose(h, "Show", Role::Button);
}

fn background_menu(h: &mut Harness<'_, SoundApp>) {
    let show = h.get_by_role_and_label(Role::Button, "Show").rect();
    click(h, pos2(show.left() - 25.0, show.center().y), PointerButton::Secondary);
}

fn assert_view_flags(h: &Harness<'_, SoundApp>, expected: [bool; 4]) {
    let flags = &h.state().engine.session().edit.flags;
    for ((label, flag), on) in VIEWS.into_iter().zip(expected) {
        assert_eq!(flags.contains(flag), on, "{label} flag");
    }
}

fn assert_local_menu(h: &Harness<'_, SoundApp>, expected: [bool; 4]) {
    assert_view_flags(h, expected);
    for ((label, _), on) in VIEWS.into_iter().zip(expected) {
        let item = h.get_by_role_and_label(Role::CheckBox, label).accesskit_node();
        assert_eq!(item.toggled(), Some(if on { Toggled::True } else { Toggled::False }), "{label} menu state");
        assert!(!item.is_disabled(), "{label} is available");
    }
    assert!(h.query_by_label("Synchronization").is_none());
    assert!(h.query_by_label("Tempo Sync").is_none());
}

#[test]
fn transport_view_menus_and_global_view_share_checked_actions() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("window.transport", json!({})).unwrap();
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1200.0, 850.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(5);
    assert_view_flags(&h, [false; 4]);
    assert!(h.query_by_label("Pre/Post").is_none());

    show_menu(&mut h);
    assert_local_menu(&h, [false; 4]);
    choose(&mut h, "Counters", Role::CheckBox);
    background_menu(&mut h);
    assert_local_menu(&h, [true, false, false, false]);
    choose(&mut h, "MIDI Controls", Role::CheckBox);
    show_menu(&mut h);
    assert_local_menu(&h, [true, true, false, false]);
    choose(&mut h, "Output Meters", Role::CheckBox);
    background_menu(&mut h);
    assert_local_menu(&h, [true, true, true, false]);
    choose(&mut h, "Expanded", Role::CheckBox);
    assert_view_flags(&h, [true; 4]);

    choose(&mut h, "View", Role::Button);
    choose(&mut h, "Transport", Role::Button);
    for (label, _) in VIEWS {
        assert!(h.query_by_role_and_label(Role::Button, &format!("✔ {label}")).is_some(), "{label} checked in View");
    }
    choose(&mut h, "✔ Counters", Role::Button);
    assert_view_flags(&h, [false, true, true, true]);
    h.key_press(Key::Escape);
    h.run_steps(3);
    show_menu(&mut h);
    assert_local_menu(&h, [false, true, true, true]);
    h.key_press(Key::Escape);
    h.run_steps(3);

    let pre_post = h.state().engine.session().edit.pre_post_roll;
    let at = h.get_by_label("Pre/Post").rect().center();
    click(&mut h, at, PointerButton::Primary);
    assert_ne!(h.state().engine.session().edit.pre_post_roll, pre_post);
    assert_view_flags(&h, [false, true, true, true]);
    assert!(!h.state().is_playing());
    assert!(!h.state().engine.transport.recording);
}
