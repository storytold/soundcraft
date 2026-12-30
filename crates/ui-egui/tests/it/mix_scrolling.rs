use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, MouseWheelUnit, Pos2, Vec2, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

pub(super) fn mix(size: Vec2, count: usize) -> Harness<'static, SoundApp> {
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

pub(super) fn wheel(h: &mut Harness<SoundApp>, at: Pos2, delta: Vec2) {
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
fn a_short_mix_reveals_its_lower_controls_by_wheel_and_thumb() {
    let size = vec2(1000.0, 600.0);
    let mut h = mix(size, 1);
    let top = "Insert A for Channel 1";
    let fader = "Channel 1 level";
    let initial = h.get_by_label(top).rect().center();
    let before = h.state().engine.session().clone();
    let bar = h.get_by_role_and_label(Role::ScrollBar, "Mix").rect();
    assert!(bar.height() > bar.width());
    assert!(h.get_by_label(fader).rect().top() > bar.bottom());

    wheel(&mut h, initial, vec2(0.0, -900.0));
    let bar = h.get_by_role_and_label(Role::ScrollBar, "Mix").rect();
    let fader_rect = h.get_by_label(fader).rect();
    assert!(bar.y_range().contains(fader_rect.top()) && bar.y_range().contains(fader_rect.bottom()));
    assert_eq!(h.get_by_label(top).rect().center().x, initial.x);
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

    let after = h.state().engine.session();
    assert_eq!(after.edit.selected_tracks, before.edit.selected_tracks);
    assert_eq!(after.edit.zoom.scroll, before.edit.zoom.scroll);
    assert_eq!(after.tracks[0].mixer.output, before.tracks[0].mixer.output);
    assert_eq!(after.tracks[0].mixer.volume_db, before.tracks[0].mixer.volume_db);
}

#[test]
fn tab_reveals_a_clipped_mix_control_without_changing_horizontal_scroll() {
    let size = vec2(1000.0, 600.0);
    let mut h = mix(size, 14);
    let anchor = "Insert A for Channel 8";
    let record = "Record enable for Channel 8";
    let solo = "Solo for Channel 8";
    let mute = "Mute for Channel 8";
    let first = h.get_by_label("Insert A for Channel 1").rect().center();
    let unscrolled_x = h.get_by_label(anchor).rect().center().x;

    // Start with both axes able to scroll, and a nonzero horizontal offset.
    wheel(&mut h, first, vec2(-350.0, 0.0));
    let scrolled = h.get_by_label(anchor).rect();
    assert!(scrolled.center().x < unscrolled_x - 20.0 && scrolled.left() > 0.0 && scrolled.right() < size.x);
    // Fit Record in the viewport while leaving the following Solo/Mute row clipped.
    let record_bottom = h.get_by_label(record).rect().bottom();
    let mute_bottom = h.get_by_label(mute).rect().bottom();
    let clip_bottom = h.get_by_role_and_label(Role::ScrollBar, "Mix").rect().bottom();
    h.set_size(vec2(size.x, size.y + (record_bottom + mute_bottom) * 0.5 - clip_bottom));
    h.run_steps(20);

    let visible = h.get_by_role_and_label(Role::ScrollBar, "Mix").rect().y_range();
    let record_button = h.get_by_label(record);
    assert!(visible.contains(record_button.rect().top()) && visible.contains(record_button.rect().bottom()));
    record_button.focus();
    h.run_steps(2);
    assert!(h.get_by_label(record).accesskit_node().is_focused());

    let bar = h.get_by_role_and_label(Role::ScrollBar, "Mix").rect();
    let before_tab_x = h.get_by_label(anchor).rect().center().x;
    assert!((before_tab_x - scrolled.center().x).abs() < 2.0);
    assert!(h.get_by_label(mute).rect().bottom() > bar.bottom(), "the Mute button must start clipped");
    h.key_press(Key::Tab);
    h.step();
    assert!(h.get_by_label(solo).accesskit_node().is_focused(), "Tab from Record must focus Solo");
    h.key_press(Key::Tab);
    h.step();
    assert!(h.get_by_label(mute).accesskit_node().is_focused(), "Tab from Solo must focus Mute");

    h.run_steps(20);
    let visible = h.get_by_role_and_label(Role::ScrollBar, "Mix").rect().y_range();
    let button = h.get_by_label(mute);
    assert!(button.accesskit_node().is_focused());
    assert!(visible.contains(button.rect().top()) && visible.contains(button.rect().bottom()), "focused Mute button is still clipped");
    assert!((h.get_by_label(anchor).rect().center().x - before_tab_x).abs() < 2.0, "Tab changed the horizontal scroll position");
}

#[test]
fn a_tall_mix_still_scrolls_horizontally_when_the_strips_overflow() {
    // Tall enough for a strip with every view on (All), so only the width overflows.
    let further_sections = soundcraft_engine::cmd::INSERT_SECTIONS.len() - 2;
    let size = vec2(1000.0, 1400.0 + 110.0 * further_sections as f32);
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
