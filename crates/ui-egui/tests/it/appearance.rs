use egui::accesskit::Role;
use egui::{Event, Modifiers, PointerButton, Pos2, Vec2, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable};
use soundcraft_ui_egui::{Services, SoundApp};

const WINDOW_PX: Vec2 = vec2(1600.0, 1000.0);

/// The painted palette is process-wide: tests that set a custom look take turns, so one test's look does not
/// repaint another's window mid-test.
fn one_look_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    static LOOK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOOK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn frame(h: &mut Harness<'_, SoundApp>, px: Pos2, pressed: Option<bool>) {
    let zoom = h.ctx.zoom_factor();
    h.set_size(WINDOW_PX / zoom);
    let pos = (px.to_vec2() / zoom).to_pos2();
    h.input_mut().events.push(Event::PointerMoved(pos));
    if let Some(pressed) = pressed {
        h.input_mut().events.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    }
    h.step();
}

#[test]
fn interface_scale_slider_follows_the_pointer() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("window.ui_customization", serde_json::json!({"section": "general"})).unwrap();
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(WINDOW_PX)
        .with_pixels_per_point(1.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(6);
    let rail = h.get_by_role_and_label(Role::Slider, "Interface scale").rect();
    let start = pos2(rail.left() + rail.width() / 3.0, rail.center().y);
    let end = pos2(rail.right() + 40.0, rail.center().y);
    frame(&mut h, start, Some(true));
    let mut scales = vec![];
    for i in 1..=20 {
        frame(&mut h, start.lerp(end, i as f32 / 20.0), None);
        scales.push(h.state().extra.ui_scale);
    }
    assert!(scales.windows(2).all(|w| w[0] <= w[1]), "{scales:?}");
    frame(&mut h, end, Some(false));
    frame(&mut h, end, None);
    assert_eq!(h.state().extra.ui_scale, 1.5);
    assert_eq!(h.ctx.zoom_factor(), 1.5);
}

fn customization_window(app: SoundApp) -> Harness<'static, SoundApp> {
    let mut app = app;
    app.extra.show_ui_customization = true;
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(WINDOW_PX)
        .with_pixels_per_point(1.0)
        .build_ui_state(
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

/// Type `color` into a colour's hex field without pressing Enter.
fn type_color(h: &mut Harness<'_, SoundApp>, field: &str, color: &str) {
    h.get_by_label(field).focus();
    h.run_steps(1);
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
    h.get_by_label(field).type_text(color);
    h.run_steps(1);
}

#[test]
fn export_takes_a_color_still_being_typed() {
    let _look = one_look_at_a_time();
    use craft_theme::{ColorToken, Mode};
    let file = std::env::temp_dir().join(format!("soundcraft-look-draft-{}.json", std::process::id()));
    let target = file.clone();
    let services = Services { pick_save: Some(Box::new(move |_, _| Some(target.clone()))), ..Services::default() };
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, services);
    app.run("window.ui_customization", serde_json::json!({"section": "general"})).unwrap();
    let mut h = customization_window(app);
    type_color(&mut h, "Panels, hex color", "#203040");
    h.get_by_role_and_label(Role::Button, "Export…").click();
    h.run_steps(3);
    let ours = egui::Color32::from_rgb(0x20, 0x30, 0x40);
    assert_eq!(h.state().ui.custom_look.color(Mode::Dark, ColorToken::SurfacePanel), Some(ours), "the typed color is applied first");
    let written = std::fs::read_to_string(&file).unwrap_or_default();
    let _ = std::fs::remove_file(&file);
    assert!(written.to_ascii_lowercase().contains("#203040"), "and exported: {written}");
    let _ = h.state_mut().run("ui.theme.reset", serde_json::json!({}));
    h.run_steps(2);
}

#[test]
fn a_color_being_typed_stays_in_its_own_mode_when_the_mode_changes() {
    let _look = one_look_at_a_time();
    use craft_theme::{ColorToken, Mode};
    let file = std::env::temp_dir().join(format!("soundcraft-look-mode-draft-{}.json", std::process::id()));
    let target = file.clone();
    let services = Services { pick_save: Some(Box::new(move |_, _| Some(target.clone()))), ..Services::default() };
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, services);
    app.run("ui.theme", serde_json::json!({"mode": "dark"})).unwrap();
    app.run("window.ui_customization", serde_json::json!({"section": "general"})).unwrap();
    let mut h = customization_window(app);
    type_color(&mut h, "Panels, hex color", "#203040");
    // The mode changes while the Dark field still holds the typed color, then a footer action commits drafts.
    h.state_mut().run("ui.theme", serde_json::json!({"mode": "light"})).unwrap();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Export…").click();
    h.run_steps(3);
    let _ = std::fs::remove_file(&file);
    let look = &h.state().ui.custom_look;
    assert_eq!(look.color(Mode::Light, ColorToken::SurfacePanel), None, "a color typed for Dark never lands in Light");
    assert_eq!(look.color(Mode::Dark, ColorToken::SurfacePanel), Some(egui::Color32::from_rgb(0x20, 0x30, 0x40)), "it lands in Dark");
    let _ = h.state_mut().run("ui.theme.reset", serde_json::json!({}));
    let _ = h.state_mut().run("ui.theme", serde_json::json!({"mode": "dark"}));
    h.run_steps(2);
}

#[test]
fn a_hard_to_read_pair_is_said_next_to_the_color() {
    let _look = one_look_at_a_time();
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    for token in ["surface.panel", "text.normal"] {
        app.run("ui.theme.color", serde_json::json!({"token": token, "color": "#202020", "mode": "dark"})).unwrap();
    }
    app.run("window.ui_customization", serde_json::json!({"section": "general"})).unwrap();
    let mut h = customization_window(app);
    assert!(h.query_by_label_contains("Low contrast with Panels").is_some(), "the warning is in words next to Text");
    let _ = h.state_mut().run("ui.theme.reset", serde_json::json!({}));
    h.run_steps(2);
    assert!(h.query_by_label_contains("Low contrast with").is_none(), "and goes with the colors");
}

#[test]
fn each_reset_button_says_which_color_it_is_for() {
    let _look = one_look_at_a_time();
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    for token in ["surface.panel", "surface.raised"] {
        app.run("ui.theme.color", serde_json::json!({"token": token, "color": "#203040", "mode": "dark"})).unwrap();
    }
    app.run("window.ui_customization", serde_json::json!({"section": "general"})).unwrap();
    let mut h = customization_window(app);
    let names: Vec<String> = h
        .get_all_by_role(Role::Button)
        .filter_map(|n| n.accesskit_node().label())
        .filter(|name| name.starts_with("Reset") && !["Reset section", "Reset all"].contains(&name.as_str()))
        .collect();
    assert_eq!(names.len(), 2, "one per changed color: {names:?}");
    assert_ne!(names[0], names[1], "a screen reader must tell them apart");
    for (name, color) in names.iter().zip(["Panels", "Raised panels"]) {
        assert!(name.contains(color), "`{name}` must say {color}");
    }
    // The name is that row's: pressing it clears that color only.
    h.get_by_role_and_label(Role::Button, &names[0]).click();
    h.run_steps(3);
    let look = &h.state().ui.custom_look;
    assert_eq!(look.color(craft_theme::Mode::Dark, craft_theme::ColorToken::SurfacePanel), None);
    assert!(look.color(craft_theme::Mode::Dark, craft_theme::ColorToken::SurfaceRaised).is_some());
    let _ = h.state_mut().run("ui.theme.reset", serde_json::json!({}));
    h.run_steps(2);
}

#[test]
fn a_warning_wraps_inside_the_window_and_moves_nothing_sideways() {
    let _look = one_look_at_a_time();
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("window.ui_customization", serde_json::json!({"section": "edit"})).unwrap();
    let mut h = customization_window(app);
    // The field after the swatch, and the footer's last button, which stands at the window's right edge.
    let places = |h: &Harness<'_, SoundApp>| {
        let field = h.get_by_label("Insertion point, hex color").rect();
        (field.left(), h.get_by_role_and_label(Role::Button, "Reset all").rect().right())
    };
    let before = places(&h);
    h.state_mut().run("ui.theme.color", serde_json::json!({"token": "overlay.caret", "color": "#ff8800", "mode": "dark"})).unwrap();
    h.run_steps(6);
    let warning = h.get_by_label_contains("Low contrast with");
    let words = warning.accesskit_node().label().unwrap_or_default();
    assert!(!words.contains("overlay."), "the other color has a plain name: {words}");
    let after = places(&h);
    assert_eq!(after, before, "the fields and the window's edge must stay put");
    assert!(warning.rect().right() <= after.1, "the warning must stay inside the window");
    let _ = h.state_mut().run("ui.theme.reset", serde_json::json!({}));
    h.run_steps(2);
}

#[test]
fn a_color_typed_in_the_customization_window_changes_the_look() {
    let _look = one_look_at_a_time();
    use craft_theme::{ColorToken, Mode};
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.extra.show_ui_customization = true;
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(WINDOW_PX)
        .with_pixels_per_point(1.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    // The sidebar picks the section by keyboard as by pointer.
    h.get_by_label("Edit window").focus();
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    let field = h.get_by_label("Track lanes, hex color");
    field.focus();
    h.run_steps(1);
    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
    h.get_by_label("Track lanes, hex color").type_text("#203040");
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    let lanes = h.state().ui.custom_look.color(Mode::Dark, ColorToken::SurfaceLane);
    assert_eq!(lanes, Some(egui::Color32::from_rgb(0x20, 0x30, 0x40)));
    // Custom is said in words, not by color alone.
    h.get_by_label("Custom");
    h.get_by_role_and_label(Role::Button, "Reset section").click();
    h.run_steps(3);
    assert_eq!(h.state().ui.custom_look, Default::default(), "Reset section clears the section's colors");
}
