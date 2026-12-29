//! Both Transport window menus and View > Transport show the sections the window actually renders.

use egui::accesskit::{Role, Toggled};
use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect, pos2, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

const SHOW_TRANSPORT_SECTIONS: &str = "Show: Transport sections";
const VIEWS: [&str; 4] = ["Counters", "MIDI Controls", "Output Meters", "Expanded"];

/// One frame in the host's order (`apps/soundcraft/src/main.rs`): the raw-input hook, then `before_input`
/// (where the runtime hands over the rows picked in the global menu last frame).
fn step(h: &mut Harness<'_, SoundApp>) {
    let mut raw = std::mem::take(h.input_mut());
    let ctx = h.ctx.clone();
    h.state_mut().raw_input_hook(&ctx, &mut raw);
    h.state_mut().before_input(&ctx, &raw);
    *h.input_mut() = raw;
    h.step();
}

fn run(h: &mut Harness<'_, SoundApp>, frames: usize) {
    for _ in 0..frames {
        step(h);
    }
}

fn click(h: &mut Harness<'_, SoundApp>, pos: Pos2, button: PointerButton) {
    h.input_mut().events.push(Event::PointerMoved(pos));
    step(h);
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE });
        step(h);
    }
    run(h, 4);
}

fn named_menu_control(h: &Harness<'_, SoundApp>, label: &str, role: Role) -> (Rect, bool) {
    // The global menu button appends a space when it has an empty shortcut.
    let mut matches = h.query_all_by(|node| node.role() == role && node.label().is_some_and(|name| name.trim_end() == label));
    let item = matches.next().unwrap_or_else(|| panic!("missing {role:?} with label {label:?}"));
    assert!(matches.next().is_none(), "more than one {role:?} with label {label:?}");
    (item.rect(), item.accesskit_node().is_disabled())
}

fn choose(h: &mut Harness<'_, SoundApp>, label: &str, role: Role) {
    let (rect, disabled) = named_menu_control(h, label, role);
    assert!(!disabled, "{label} must be enabled before choosing it");
    click(h, rect.center(), PointerButton::Primary);
}

fn show_menu(h: &mut Harness<'_, SoundApp>) {
    choose(h, SHOW_TRANSPORT_SECTIONS, Role::Button);
}

fn background_menu(h: &mut Harness<'_, SoundApp>) {
    let show = h.get_by_role_and_label(Role::Button, SHOW_TRANSPORT_SECTIONS).rect();
    click(h, pos2(show.left() - 25.0, show.center().y), PointerButton::Secondary);
}

fn assert_local_menu(h: &Harness<'_, SoundApp>, expected: [bool; 4], forced: &[&str]) {
    for (label, on) in VIEWS.into_iter().zip(expected) {
        let item = h.get_by_role_and_label(Role::CheckBox, label).accesskit_node();
        assert_eq!(item.toggled(), Some(if on { Toggled::True } else { Toggled::False }), "{label} menu state");
        assert_eq!(item.is_disabled(), forced.contains(&label), "{label} availability");
    }
    assert!(h.query_by_label("Synchronization").is_none());
    assert!(h.query_by_label("Tempo Sync").is_none());
}

fn assert_sections(h: &Harness<'_, SoundApp>, counters: bool, midi: bool) {
    let session = h.state().engine.session();
    let position = session.format_position(h.state().position(), session.edit.main_counter);
    let show = h.get_by_role_and_label(Role::Button, SHOW_TRANSPORT_SECTIONS).rect();
    // The main counter is the large label below the Transport controls, distinct from the
    // toolbar counter and the smaller Start/End values in the Expanded grid.
    let counter = h.query_all_by_label(&position).any(|node| {
        let rect = node.rect();
        rect.top() > show.bottom() && rect.top() < show.bottom() + 90.0 && rect.height() > 16.0
    });
    assert_eq!(counter, counters, "Transport counter visibility");
    assert_eq!(h.query_by_label("Pre/Post").is_some(), midi, "Transport MIDI controls visibility");
}

#[test]
fn transport_view_menus_and_global_view_share_checked_actions() {
    let mut engine = soundcraft_engine::Engine::default();
    engine.session_mut().edit.flags.clear();
    let mut app = SoundApp::new(engine, None, Services::default());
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
    assert!(h.state().engine.session().edit.flags.is_empty(), "exercise the legacy layout");
    assert_sections(&h, true, false);

    show_menu(&mut h);
    assert_local_menu(&h, [true, false, false, false], &[]);
    choose(&mut h, "MIDI Controls", Role::CheckBox);
    assert_sections(&h, true, true);

    background_menu(&mut h);
    assert_local_menu(&h, [true, true, false, false], &[]);
    choose(&mut h, "Counters", Role::CheckBox);
    assert_sections(&h, false, true);

    show_menu(&mut h);
    assert_local_menu(&h, [false, true, false, false], &[]);
    choose(&mut h, "MIDI Controls", Role::CheckBox);
    assert_sections(&h, false, false);

    show_menu(&mut h);
    assert_local_menu(&h, [false, false, false, false], &[]);
    choose(&mut h, "Expanded", Role::CheckBox);
    assert_sections(&h, true, true);

    background_menu(&mut h);
    assert_local_menu(&h, [true, true, false, true], &["Counters", "MIDI Controls"]);
    choose(&mut h, "Output Meters", Role::CheckBox);
    assert_sections(&h, true, true);

    choose(&mut h, "View", Role::MenuItem);
    choose(&mut h, "Transport", Role::MenuItem);
    for (label, on) in VIEWS.into_iter().zip([true, true, true, true]) {
        let item = h.get_by_role_and_label(Role::MenuItemCheckBox, label).accesskit_node();
        assert_eq!(item.toggled(), Some(if on { Toggled::True } else { Toggled::False }), "{label} global menu state");
        assert_eq!(item.is_disabled(), matches!(label, "Counters" | "MIDI Controls"), "{label} global menu availability");
    }
    choose(&mut h, "Expanded", Role::MenuItemCheckBox);
    assert_sections(&h, false, false);

    show_menu(&mut h);
    assert_local_menu(&h, [false, false, true, false], &[]);
    choose(&mut h, "MIDI Controls", Role::CheckBox);
    assert_sections(&h, false, true);

    show_menu(&mut h);
    assert_local_menu(&h, [false, true, true, false], &[]);
    h.key_press(Key::Escape);
    h.run_steps(3);

    let pre_post = h.state().engine.session().edit.pre_post_roll;
    let at = h.get_by_label("Pre/Post").rect().center();
    click(&mut h, at, PointerButton::Primary);
    assert_ne!(h.state().engine.session().edit.pre_post_roll, pre_post);
    assert_sections(&h, false, true);
    assert!(!h.state().is_playing());
    assert!(!h.state().engine.transport.recording);
}

#[test]
fn a_right_click_on_a_transport_button_does_not_open_the_section_menu() {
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

    // The main toolbar has a Play button too: take the one inside the Transport window.
    let window = h.get_by_role_and_label(Role::Window, "Transport").rect();
    let play = h
        .query_all_by_role_and_label(Role::Button, "Play")
        .map(|node| node.rect())
        .find(|rect| window.contains_rect(*rect))
        .expect("the Transport window has a Play button");
    let record = h.get_by_label("transport.record").rect();
    for (button, at) in [("Play", play.center()), ("Record", record.center())] {
        click(&mut h, at, PointerButton::Secondary);
        assert!(h.query_by_role_and_label(Role::CheckBox, "Counters").is_none(), "right-click on {button}");
        if button == "Play" {
            assert!(h.query_by_label("Half-Speed Playback").is_some(), "Play's own menu opens");
            // Escape closes the menu; with no menu open it would close the window.
            h.key_press(Key::Escape);
            h.run_steps(3);
        }
    }

    // The same window still offers the menu from its background.
    background_menu(&mut h);
    assert!(h.query_by_role_and_label(Role::CheckBox, "Counters").is_some());
}
