use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, MouseWheelUnit, Pos2, Vec2, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

fn mix(size: Vec2, count: usize) -> Harness<'static, SoundApp> {
    let mut engine = soundcraft_engine::Engine::default();
    for n in 1..=count {
        engine.execute("track.new", &json!({"name": format!("Channel {n}"), "format": "stereo"})).unwrap();
    }
    let mut app = SoundApp::new(engine, None, Services::default());
    app.ui.window = MainWindow::Mix;
    app.run("view.mix_section", json!({"section": "all"})).unwrap();
    let mut h = Harness::builder()
        .with_size(size)
        .with_step_dt(1.0 / 60.0)
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(20);
    h
}

fn wheel(h: &mut Harness<SoundApp>, at: Pos2, delta: Vec2) {
    h.hover_at(at);
    h.run_steps(2);
    h.event(Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta,
        modifiers: Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
    });
    h.run_steps(25);
}

#[test]
fn a_short_mix_reveals_its_lower_controls_by_wheel_thumb_and_tab() {
    let size = vec2(1000.0, 600.0);
    let mut h = mix(size, 1);
    let top = "Insert A for Channel 1";
    let fader = "Channel 1 level";
    let mute = "Mute for Channel 1";
    let initial = h.get_by_label(top).rect().center();
    let before = h.state().engine.session().clone();
    assert!(h.get_by_label(fader).rect().top() > size.y);

    wheel(&mut h, initial, vec2(0.0, -900.0));
    assert!(h.get_by_label(fader).rect().bottom() < size.y);
    assert_eq!(h.get_by_label(top).rect().center().x, initial.x);
    let bar = h.get_by_role_and_label(Role::ScrollBar, "Mix").rect();
    let thumb = pos2(bar.center().x, bar.bottom() - 8.0);
    let toward_top = pos2(thumb.x, bar.top() + 8.0);
    h.hover_at(thumb);
    h.run_steps(2);
    h.drag_at(thumb);
    h.run_steps(2);
    h.hover_at(toward_top);
    h.run_steps(4);
    h.drop_at(toward_top);
    h.run_steps(16);
    assert!((h.get_by_label(top).rect().center().y - initial.y).abs() < 2.0);

    h.get_by_label("Comments for Channel 1").click();
    h.run_steps(2);
    for _ in 0..20 {
        h.key_press(Key::Tab);
        h.run_steps(4);
        if h.get_by_label(mute).accesskit_node().is_focused() {
            break;
        }
    }
    h.run_steps(20);
    let button = h.get_by_label(mute);
    assert!(button.accesskit_node().is_focused());
    assert!(button.rect().bottom() <= size.y);

    let after = h.state().engine.session();
    assert_eq!(after.edit.selected_tracks, before.edit.selected_tracks);
    assert_eq!(after.edit.zoom.scroll, before.edit.zoom.scroll);
    assert_eq!(after.tracks[0].mixer.output, before.tracks[0].mixer.output);
    assert_eq!(after.tracks[0].mixer.volume_db, before.tracks[0].mixer.volume_db);
}

#[test]
fn a_tall_mix_still_scrolls_horizontally_when_the_strips_overflow() {
    let size = vec2(1000.0, 1000.0);
    let mut h = mix(size, 14);
    let first = h.get_by_label("Insert A for Channel 1").rect().center();
    let last = "Insert A for Channel 14";
    assert!(h.get_by_label(last).rect().left() > size.x);
    assert!(h.query_by_role_and_label(Role::ScrollBar, "Mix").is_none());

    wheel(&mut h, first, vec2(-900.0, 0.0));
    let last = h.get_by_label(last).rect();
    assert!(last.right() <= size.x);
    assert_eq!(last.center().y, first.y);
}
