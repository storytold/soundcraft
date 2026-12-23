use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_engine::cmd::{ScaleChoice, midi_editor_scale};
use soundcraft_midi::{KeyScale, Scale};
use soundcraft_ui_egui::{Services, SoundApp};

/// The demo in D minor with the Keys track selected, so its MIDI clip is in the MIDI Editor.
fn app() -> SoundApp {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.show_midi_editor = true;
    app.run("event.add_key_change", json!({"key": "D minor", "at": 0})).unwrap();
    app.run("edit.select", json!({"tracks": ["Keys"]})).unwrap();
    app
}

fn harness() -> Harness<'static, SoundApp> {
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app(),
        );
    for _ in 0..3 {
        h.step();
    }
    h
}

fn value(h: &Harness<'_, SoundApp>, name: &str) -> String {
    h.get_by_role_and_label(Role::ComboBox, name).value().unwrap_or_default()
}

fn choice(h: &Harness<'_, SoundApp>) -> ScaleChoice {
    midi_editor_scale(h.state().engine.session())
}

#[test]
fn the_picker_follows_the_session_key_until_a_scale_is_chosen() {
    let mut h = harness();
    let following = value(&h, "Scale");
    assert!(following.contains("Session key") && following.contains("D Natural Minor"), "{following}");
    assert_eq!(value(&h, "Scale root"), "D");

    // Choosing a scale while following keeps the followed root.
    h.get_by_role_and_label(Role::ComboBox, "Scale").click();
    h.run();
    h.get_by_label("Dorian").click();
    h.run();
    assert_eq!(choice(&h), ScaleChoice::Fixed(KeyScale::new(2, Scale::Dorian)));
    assert_ne!(value(&h, "Scale"), following, "the picker no longer says it follows the session key");

    // An automation call shows in the picker too.
    h.state_mut().run("midi.scale", json!({"scale": "none"})).unwrap();
    h.run();
    assert_eq!(value(&h, "Scale"), "None");
    assert_eq!(value(&h, "Scale root"), "–");
}

fn focused(h: &Harness<'_, SoundApp>) -> Vec<String> {
    h.query_all(egui_kittest::kittest::by()).filter(|n| n.accesskit_node().is_focused()).filter_map(|n| n.accesskit_node().label()).collect()
}

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.key_press(key);
    h.run();
}

#[test]
fn the_scale_picker_works_from_the_keyboard() {
    let mut h = harness();
    h.get_by_role_and_label(Role::ComboBox, "Scale root").focus();
    h.run();
    // Enter opens the roots; arrows move focus down C, C#, D … to G; Enter chooses it.
    press(&mut h, Key::Enter);
    for _ in 0..8 {
        press(&mut h, Key::ArrowDown);
    }
    assert_eq!(focused(&h), ["G"]);
    press(&mut h, Key::Enter);
    assert_eq!(choice(&h), ScaleChoice::Fixed(KeyScale::new(7, Scale::NaturalMinor)), "a root keeps the followed scale");
    assert_eq!(h.query_all_by_label("G").count(), 0, "choosing closes the menu");
    assert_eq!(focused(&h), ["Scale root"], "focus returns to the picker");
    // Escape closes the menu without a choice and also returns focus.
    press(&mut h, Key::Enter);
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::Escape);
    assert_eq!(focused(&h), ["Scale root"]);
    assert_eq!(choice(&h), ScaleChoice::Fixed(KeyScale::new(7, Scale::NaturalMinor)));
}

/// The pickers sit in the toolbar: at every editor width they are whole, clear of the view switch,
/// the tools and the other toolbar controls, and a click opens them.
#[test]
fn the_pickers_stay_whole_and_clickable_at_every_editor_width() {
    // From the narrowest the dock allows, through both sides of the toolbar's move to its own row.
    for width in [420.0, 560.0, 700.0, 850.0, 1000.0, 1400.0] {
        let editor = Rect::from_min_size(Pos2::ZERO, vec2(width, 320.0));
        let setup = |ctx: &egui::Context| {
            soundcraft_ui_egui::framework::install_headless(ctx);
            soundcraft_ui_egui::fonts::install(ctx, false);
        };
        let mut h = Harness::builder().with_context_setup(setup).with_size(editor.size()).build_ui_state(
            move |ui, app: &mut SoundApp| {
                ui.scope_builder(egui::UiBuilder::new().max_rect(editor), |ui| soundcraft_ui_egui::panels::midi_editor::show(app, ui));
            },
            app(),
        );
        h.run_steps(4);
        let pickers = ["Scale root", "Scale"].map(|name| h.get_by_role_and_label(Role::ComboBox, name).rect());
        let others: Vec<Rect> = h.query_all_by_role(Role::RadioButton).chain(h.query_all_by_role(Role::Button)).map(|n| n.rect()).collect();
        assert!(others.len() > 6, "the switch, the tools and the toolbar are there");
        for (i, r) in pickers.iter().enumerate() {
            assert!(editor.contains_rect(*r), "{width}: picker {i} lies inside the editor: {r:?}");
            let clear = |o: &Rect| !o.shrink(0.5).intersects(r.shrink(0.5));
            assert!(others.iter().chain(pickers.iter().skip(i + 1)).all(clear), "{width}: picker {i} overlaps another control: {r:?}");
        }
        for (r, item) in pickers.into_iter().zip(["F#", "Dorian"]) {
            let at = r.center();
            h.event(Event::PointerMoved(at));
            h.run_steps(1);
            for pressed in [true, false] {
                h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
                h.run_steps(2);
            }
            assert!(h.query_by_label(item).is_some(), "{width}: a click on the picker opens its menu");
            press(&mut h, Key::Escape);
            assert!(h.query_by_label(item).is_none(), "{width}: and Escape closes it");
        }
    }
}

/// The neck has no rows to highlight, so the pickers are not offered there.
#[test]
fn the_pickers_show_in_the_piano_roll_only() {
    let mut h = harness();
    h.state_mut().run("midi.editor_view", json!({"view": "fretboard"})).unwrap();
    h.run();
    assert!(h.query_by_role_and_label(Role::ComboBox, "Scale").is_none());
    h.state_mut().run("midi.editor_view", json!({"view": "piano_roll"})).unwrap();
    h.run();
    assert!(h.query_by_role_and_label(Role::ComboBox, "Scale").is_some());
}
