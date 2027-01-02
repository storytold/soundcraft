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

/// The colour across a strip's top stays in view, over its controls, as the Mix scrolls down.
#[test]
fn the_colour_at_a_strips_top_stays_as_the_mix_scrolls_down() {
    let mut h = mix(vec2(1000.0, 600.0), 1);
    let color = h.state().engine.session().tracks[0].color;
    let band = |h: &Harness<'_, SoundApp>| {
        let fader = h.get_by_label("Channel 1 level").rect();
        let rows = h.output().shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Rect(r)
                if r.fill == egui::Color32::from_rgb(color[0], color[1], color[2])
                    && r.rect.x_range().contains(fader.center().x)
                    && r.rect.max.y < fader.min.y =>
            {
                Some((r.rect, s.clip_rect))
            }
            _ => None,
        });
        rows.min_by(|a, b| a.0.min.y.total_cmp(&b.0.min.y)).expect("a band over the fader")
    };
    let top = "Insert A for Channel 1";
    let (before, control) = (band(&h).0, h.get_by_label(top).rect());
    wheel(&mut h, control.center(), vec2(0.0, -300.0));
    assert!(h.get_by_label(top).rect().max.y < control.min.y - 100.0, "the strip scrolled");
    let (after, clip) = band(&h);
    assert_eq!(after, before);
    assert!(clip.contains_rect(after.shrink(0.5)), "the band {after:?} is cut by {clip:?}");
}

/// The button by the scroll bar opens, from the keyboard, a list that shows and hides the strips' sections and stays
/// open for the next one; Escape gives the focus back to the button.
#[test]
fn the_sections_button_hides_and_shows_a_section_by_keyboard() {
    let mut h = mix(vec2(1000.0, 1400.0), 1);
    let (button, output) = ("Show or hide strip sections", "Output for Channel 1");
    let open = |h: &Harness<'_, SoundApp>| h.get_by_label(button).accesskit_node().data().is_expanded();
    assert_eq!(open(&h), Some(false));
    h.get_by_label(button).focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(4);
    assert_eq!(open(&h), Some(true), "the button says that its list is open");
    for shown in [false, true] {
        h.get_by_role_and_label(Role::CheckBox, "I/O").focus();
        h.run_steps(2);
        h.key_press(Key::Space);
        h.run_steps(4);
        assert_eq!(h.query_by_label(output).is_some(), shown);
    }
    h.key_press(Key::Escape);
    h.run_steps(4);
    assert!(h.query_by_role_and_label(Role::CheckBox, "I/O").is_none(), "Escape closes the list");
    assert!(h.get_by_label(button).accesskit_node().is_focused());
}

/// Tab and the arrow keys go from row to row in the sections button's list, and Space switches the row they reached.
#[test]
fn the_sections_buttons_rows_are_reached_with_tab_and_the_arrow_keys() {
    for key in [Key::Tab, Key::ArrowDown] {
        let mut h = mix(vec2(1000.0, 1400.0), 1);
        h.get_by_label("Show or hide strip sections").focus();
        h.run_steps(2);
        h.key_press(Key::Enter);
        h.run_steps(4);
        for row in ["Inserts A-E", "Inserts F-J", "Sends A-E", "Sends F-J"] {
            assert!(h.get_by_role_and_label(Role::CheckBox, row).accesskit_node().is_focused(), "{key:?} does not reach {row}");
            h.key_press(key);
            h.run_steps(4);
        }
        let output = "Output for Channel 1";
        assert!(h.query_by_label(output).is_some());
        h.key_press(Key::Space);
        h.run_steps(4);
        assert!(h.query_by_label(output).is_none(), "Space hides the I/O section");
    }
}

/// A trackpad swipe past the Mix's edge stops there instead of pulling the strips away from it.
#[test]
fn a_swipe_past_the_edge_leaves_the_strips_in_place() {
    let mut h = mix(vec2(1000.0, 600.0), 14);
    let top = "Insert A for Channel 1";
    let at = h.get_by_label(top).rect();
    h.hover_at(at.center());
    h.run_steps(2);
    let swipe = |phase, delta| Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta,
        modifiers: Modifiers::NONE,
        phase,
        source: egui::MouseWheelSource::Trackpad,
    };
    h.event(swipe(egui::TouchPhase::Start, Vec2::ZERO));
    for _ in 0..6 {
        h.event(swipe(egui::TouchPhase::Move, vec2(40.0, 40.0)));
        h.step();
        assert_eq!(h.get_by_label(top).rect(), at);
    }
}
