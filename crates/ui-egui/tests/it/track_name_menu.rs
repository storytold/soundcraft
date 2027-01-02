//! Right-clicking a track's name opens the track menu, in the Edit and in the Mix window.

use egui::accesskit::Role;
use egui::{Event, Modifiers, PointerButton, Pos2, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_model::TrackId;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

fn right_click(h: &mut Harness<SoundApp>, at: Pos2) {
    h.hover_at(at);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: at, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
    }
    h.run_steps(3);
}

/// Right-clicking a track name opens the track menu in both the Edit window and the Mix strip.
#[test]
fn right_click_on_a_track_name_opens_the_track_menu() {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &serde_json::json!({"name": "Voice"})).unwrap();
    let app = SoundApp::new(engine, None, Services::default());
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless_linux)
        .with_size(vec2(1400.0, 900.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    let row = h.state().edit_layout.rows[0].1;
    right_click(&mut h, pos2(row[0] + 60.0, row[1] + 10.0));
    assert!(h.query_by_label("Make Inactive").is_some(), "the Edit window's name plate");

    h.key_press(egui::Key::Escape);
    h.state_mut().ui.window = MainWindow::Mix;
    h.run_steps(4);
    assert!(h.query_by_label("Make Inactive").is_none());
    let strip = h.get_by_label_contains("Record enable").rect();
    // The strip's name plate is its node named after the track, under its controls.
    let plate = h.get_all_by_label("Voice track name").map(|n| n.rect()).find(|r| r.x_range().contains(strip.center().x) && r.min.y > strip.max.y);
    right_click(&mut h, plate.expect("the Mix strip's name plate").center());
    assert!(h.query_by_label("Make Inactive").is_some(), "the Mix strip's name plate");
}

fn activation_harness(window: MainWindow) -> Harness<'static, SoundApp> {
    let mut engine = soundcraft_engine::Engine::default();
    for name in ["Voice A", "Voice B"] {
        engine.execute("track.new", &json!({"name": name})).unwrap();
    }
    engine.execute("track.make_inactive", &json!({"tracks": ["Voice B"], "inactive": true})).unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    app.ui.window = window;
    Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless_linux)
        .with_size(vec2(1400.0, 900.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        )
}

/// The header's background and colour strip take no focus, so what their menu opens hands it to the track's name plate.
#[test]
fn renaming_from_the_header_background_or_the_colour_strip_leaves_the_focus_on_the_track() {
    for strip in [false, true] {
        let mut h = activation_harness(MainWindow::Edit);
        h.run_steps(4);
        let row = h.state().edit_layout.rows[0].1;
        let name = h.get_all_by_label("Voice A track name").map(|n| n.rect()).find(|r| r.min.y >= row[1] - 1.0).expect("the name plate");
        // The strip's middle, or between the name plate and the row of keys below it.
        let at = if strip { pos2(row[0] + 3.0, (row[1] + row[3]) / 2.0) } else { pos2(name.center().x, name.max.y + 1.0) };
        right_click(&mut h, at);
        h.get_by_label("Rename...").click();
        h.run_steps(4);
        assert!(h.state().dialogs.open.is_some(), "Rename opened (strip: {strip})");
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        let focused = h.get_all_by_label("Voice A track name").filter(|n| n.is_focused()).count();
        assert_eq!(focused, 1, "strip: {strip}");
    }
}

fn activation_tracks(app: &SoundApp) -> [TrackId; 2] {
    ["Voice A", "Voice B"].map(|name| app.engine.session().track_by_name(name).unwrap().id)
}

fn activation_flags(app: &SoundApp) -> [bool; 2] {
    activation_tracks(app).map(|id| app.engine.session().track(id).unwrap().inactive)
}

/// A mouse click at `at` in frames of their own, in the host's order: a row picked in the shared menu bar reaches the
/// app through the runtime's frame output, which `before_input` reads at the start of the next frame.
pub(crate) fn host_click(h: &mut Harness<SoundApp>, at: Pos2) {
    let pressed = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    for frame in [vec![Event::PointerMoved(at)], vec![pressed(true)], vec![pressed(false)], vec![], vec![], vec![]] {
        h.input_mut().events.extend(frame);
        let mut raw = std::mem::take(h.input_mut());
        let ctx = h.ctx.clone();
        h.state_mut().raw_input_hook(&ctx, &mut raw);
        h.state_mut().before_input(&ctx, &raw);
        *h.input_mut() = raw;
        h.step();
    }
}

fn open_activation_menu(h: &mut Harness<SoundApp>, context_track: Option<TrackId>) {
    h.run_steps(4);
    let Some(id) = context_track else {
        let title = h.get_by_label("Track").rect().center();
        host_click(h, title);
        return;
    };
    let at = match h.state().ui.window {
        MainWindow::Edit => {
            let (_, row) = h.state().edit_layout.rows.iter().find(|(track, _)| *track == id.0).unwrap();
            pos2(row[0] + 60.0, row[1] + 10.0)
        }
        MainWindow::Mix => {
            let name = &h.state().engine.session().track(id).unwrap().name;
            // The strip's name plate, named for its track.
            let label = format!("{name} track name");
            let plate = h
                .query_all_by_role(Role::Button)
                .filter(|n| n.accesskit_node().label().as_deref() == Some(label.as_str()))
                .map(|n| n.rect())
                .max_by(|a, b| a.min.y.total_cmp(&b.min.y))
                .unwrap();
            plate.center()
        }
    };
    right_click(h, at);
}

fn check_activation(h: &mut Harness<SoundApp>, selected: &[TrackId], context_track: Option<TrackId>, label: &str, after: [bool; 2]) {
    h.state_mut().engine.session_mut().edit.selected_tracks = selected.to_vec();
    assert_eq!(activation_flags(h.state()), [false, true]);
    open_activation_menu(h, context_track);
    assert_eq!(h.state().engine.session().edit.selected_tracks.as_slice(), selected);
    if context_track.is_none() {
        let row = h.get_by_role_and_label(Role::MenuItem, label).rect().center();
        host_click(h, row);
    } else {
        h.get_by_label(label).click();
    }
    h.run_steps(4);
    assert_eq!(activation_flags(h.state()), after, "{label}");
    assert_eq!(h.state().engine.session().edit.selected_tracks.as_slice(), selected);
    h.key_press(egui::Key::Escape);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(4);
    assert_eq!(activation_flags(h.state()), [false, true]);
    assert_eq!(h.state().engine.session().edit.selected_tracks.as_slice(), selected);
}

#[test]
fn track_menu_labels_follow_active_inactive_and_mixed_selection() {
    let mut h = activation_harness(MainWindow::Edit);
    let [active, inactive] = activation_tracks(h.state());
    check_activation(&mut h, &[active], None, "Make Inactive", [true, true]);
    check_activation(&mut h, &[inactive], None, "Make Active", [false, false]);
    check_activation(&mut h, &[active, inactive], None, "Make Inactive", [true, true]);
}

#[test]
fn edit_and_mix_activation_labels_follow_the_context_targets() {
    for window in [MainWindow::Edit, MainWindow::Mix] {
        let mut h = activation_harness(window);
        let [active, inactive] = activation_tracks(h.state());
        check_activation(&mut h, &[active], Some(active), "Make Inactive", [true, true]);
        check_activation(&mut h, &[inactive], Some(inactive), "Make Active", [false, false]);
        check_activation(&mut h, &[active, inactive], Some(inactive), "Make Inactive", [true, true]);
        check_activation(&mut h, &[active], Some(inactive), "Make Active", [false, false]);
    }
}

/// Track › Instrument of a MIDI track whose instrument sits in an insert (an older session) names that instrument,
/// greyed out, and lists no plugin to pick: a pick would replace it with an effect.
#[test]
fn track_instrument_menu_names_an_instrument_held_in_an_insert() {
    let mut engine = soundcraft_engine::Engine::default();
    let midi = engine.execute("track.new", &json!({"name": "Seq", "kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap();
    engine.execute("edit.select", &json!({"tracks": [midi]})).unwrap();
    let instrument = soundcraft_dsp::plugins().iter().find(|p| p.is_instrument).unwrap();
    // `mix.insert` refuses an instrument now; a session saved before it did can still hold one.
    engine.session_mut().track_mut(TrackId(midi)).unwrap().mixer.inserts[0] = Some(soundcraft_model::Insert::new(instrument.id));
    let app = SoundApp::new(engine, None, Services::default());
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1400.0, 900.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h.get_by_label("Track").click();
    h.run_steps(3);
    h.get_by_label("Instrument").click();
    h.run_steps(3);
    assert!(h.query_by_label(instrument.name).is_some_and(|n| n.accesskit_node().is_disabled()), "the instrument's name, greyed out");
    for pick in ["Plugin Browser…", "Bypass", "no insert", "Built-in"] {
        assert!(h.query_by_label(pick).is_none(), "{pick}");
    }
}
