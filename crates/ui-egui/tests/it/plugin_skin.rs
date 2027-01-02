//! The looks of the plugin windows and the Skin menu that picks them: they change how the window looks, not what is in
//! it, where it is or what it does.

use egui::accesskit::Role;
use egui::{Key, Rect, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_model::TrackId;
use soundcraft_ui_egui::skin::{Display, Look};
use soundcraft_ui_egui::{Services, SoundApp, UiState};

const SLOT: usize = 4;

/// An EQ 7-Band's window in `look`, its pictures ready.
fn harness(look: Look) -> (Harness<'static, SoundApp>, TrackId) {
    harness_of("eq_7band", look)
}

/// The window of a `plugin` in `look`, its pictures ready.
fn harness_of(plugin: &str, look: Look) -> (Harness<'static, SoundApp>, TrackId) {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let track = app.engine.session().tracks[0].id;
    app.engine.execute("mix.insert", &json!({"track": track.0, "slot": SLOT, "plugin": plugin})).unwrap();
    app.ui.plugin_windows = vec![(track, SLOT)];
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.state_mut().run("ui.plugin_skin", json!({"plugin": plugin, "skin": look.id()})).unwrap();
    // Enough for the window to settle.
    h.run_steps(12);
    // The window is in the stock look until all the pictures are there.
    for _ in 0..1200 {
        if matches!(look, Look::Flat | Look::Stock) || shows_pictures(&h) {
            return (h, track);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        h.run_steps(1);
    }
    panic!("{look:?} never showed");
}

fn knobs(h: &Harness<'_, SoundApp>) -> Vec<(String, Rect)> {
    let title = h.get_by(|n| {
        n.role() == Role::Window
            && n.label()
                .is_some_and(|l| ["EQ 7-Band", "Compressor", "Expander/Gate", "De-Esser", "Convolution Reverb"].iter().any(|title| l.contains(title)))
    });
    title.get_all_by_role(Role::Slider).map(|n| (n.accesskit_node().label().unwrap_or_default(), n.rect())).collect()
}

#[test]
fn a_look_keeps_every_control_and_its_work() {
    let (stock, _) = harness(Look::Stock);
    let before = knobs(&stock);
    assert!(!before.is_empty());
    for look in [Look::Flat, Look::Metal, Look::Hardware] {
        let (mut h, track) = harness(look);
        assert_eq!(knobs(&h), before, "{look:?}");
        // The two-way switch is a lever in one of them.
        h.get_by_label("Bell, LF Type").focus();
        h.run_steps(2);
        h.key_press(Key::Enter);
        h.run_steps(2);
        let insert = h.state().engine.session().track(track).unwrap().mixer.inserts[SLOT].clone().unwrap();
        assert_eq!(insert.params.get("low_shelf_type"), Some(&1.0), "{look:?}");
    }
}

/// The looks with pictures show the compressor's gain reduction on a needle meter in the curve's place. Everything else
/// stays where it is and does what it did.
#[test]
fn a_look_keeps_the_compressors_controls_and_shows_its_reduction() {
    let (stock, _) = harness_of("compressor", Look::Stock);
    let before = knobs(&stock);
    let curve = stock.get_by_label("Output level by input level").rect();
    for look in [Look::Flat, Look::Metal, Look::Hardware] {
        let (mut h, track) = harness_of("compressor", look);
        assert_eq!(knobs(&h), before, "{look:?}");
        let limits = |h: &Harness<'_, SoundApp>| {
            h.state().engine.session().track(track).unwrap().mixer.inserts[SLOT].as_ref().unwrap().params.get("limiter").is_some_and(|on| *on >= 0.5)
        };
        for (name, on) in [("On, Limit", true), ("Off, Limit", false)] {
            h.get_by_label(name).focus();
            h.run_steps(2);
            h.key_press(Key::Enter);
            h.run_steps(2);
            assert_eq!(limits(&h), on, "{look:?}: {name}");
        }
        let needle = h.query_by_role_and_label(Role::Image, "Gain reduction").map(|n| n.rect());
        assert_eq!(needle, (look != Look::Flat).then_some(curve), "{look:?}");
        if needle.is_some() {
            h.state_mut().meters.entry(track).or_default().insert_gr[SLOT] = 9.0;
            h.step();
            let says = h.get_by_role_and_label(Role::Image, "Gain reduction").accesskit_node().value().unwrap();
            assert!(says.starts_with('-') && says != "0.0 dB", "{look:?}: {says}");
        }
    }
}

#[test]
fn a_look_keeps_the_convolution_reverbs_controls_and_their_work() {
    let (stock, _) = harness_of("ir_reverb", Look::Stock);
    let before = knobs(&stock);
    assert!(!before.is_empty());
    for look in [Look::Flat, Look::Metal, Look::Hardware] {
        let (mut h, track) = harness_of("ir_reverb", look);
        assert_eq!(knobs(&h), before, "{look:?}");
        h.get_by_label("Low Mid On").focus();
        h.run_steps(2);
        h.key_press(Key::Enter);
        h.run_steps(2);
        let insert = h.state().engine.session().track(track).unwrap().mixer.inserts[SLOT].clone().unwrap();
        assert_eq!(insert.params.get("lmf_on"), Some(&0.0), "{look:?}");
    }
}

#[test]
fn a_look_keeps_the_gates_and_the_de_essers_controls() {
    for plugin in ["expander_gate", "de_esser"] {
        let (stock, _) = harness_of(plugin, Look::Stock);
        let before = knobs(&stock);
        assert!(before.len() > 2);
        for look in [Look::Flat, Look::Metal, Look::Hardware] {
            let (h, _) = harness_of(plugin, look);
            assert_eq!(knobs(&h), before, "{plugin}: {look:?}");
            assert_eq!(h.query_by_role_and_label(Role::Image, "Gain reduction").is_some(), look != Look::Flat, "{plugin}: {look:?}");
        }
    }
}

#[test]
fn a_click_on_the_lever_flips_it_from_either_end() {
    let (mut h, track) = harness(Look::Hardware);
    // The lever stands across both halves of the switch, left of their words.
    let halves = ["Shelf, LF Type", "Bell, LF Type"].map(|half| h.get_by_label(half).rect());
    let middle = halves[0].union(halves[1]).center() - vec2(20.0, 0.0);
    let mut bells = Vec::new();
    for pos in [middle - vec2(0.0, 9.0), middle - vec2(0.0, 9.0), middle + vec2(0.0, 9.0), middle + vec2(0.0, 9.0)] {
        h.event(egui::Event::PointerMoved(pos));
        h.run_steps(1);
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            h.run_steps(1);
        }
        h.run_steps(2);
        let insert = h.state().engine.session().track(track).unwrap().mixer.inserts[SLOT].clone().unwrap();
        bells.push(insert.params.get("low_shelf_type").is_some_and(|bell| *bell >= 0.5));
    }
    assert_eq!(bells, [true, false, true, false]);
}

/// The display of a compressor's window says what it shows: the meter its reduction, the graph the output by the input.
fn shown(h: &Harness<'_, SoundApp>) -> Vec<Display> {
    let of = |label| h.query_by_role_and_label(Role::Image, label).is_some();
    [(Display::Meter, "Gain reduction"), (Display::Graph, "Output level by input level")].into_iter().filter(|(_, l)| of(l)).map(|(d, _)| d).collect()
}

#[test]
fn every_look_can_show_the_meter_and_the_graph_in_the_same_place() {
    for plugin in ["compressor", "expander_gate"] {
        let mut places = Vec::new();
        for look in Look::ALL {
            let (mut h, _) = harness_of(plugin, look);
            assert_eq!(shown(&h), [look.display()], "{plugin}: {look:?} by itself");
            for display in Display::ALL {
                h.state_mut().run("ui.plugin_display", json!({"plugin": plugin, "display": display.id()})).unwrap();
                h.run_steps(3);
                assert_eq!(shown(&h), [display], "{plugin}: {look:?}");
                let label = if display == Display::Meter { "Gain reduction" } else { "Output level by input level" };
                places.push((h.get_by_role_and_label(Role::Image, label).rect(), knobs(&h)));
            }
        }
        assert!(places.windows(2).all(|two| two[0] == two[1]), "{plugin}: something moved");
    }
}

#[test]
fn the_displays_menu_opens_by_pointer_and_keyboard_and_its_pick_stays() {
    let (mut h, track) = harness_of("compressor", Look::Metal);
    let before = h.state().engine.session().tracks[0].mixer.inserts.clone();
    h.get_by_role_and_label(Role::Image, "Gain reduction").click_secondary();
    h.run_steps(3);
    h.get_by_role_and_label(Role::RadioButton, "Graph").click();
    h.run_steps(3);
    assert_eq!(shown(&h), [Display::Graph]);
    // The pick is the kind's: it holds in another look and in the settings, and the sound knows nothing of it.
    h.state_mut().run("ui.plugin_skin", json!({"plugin": "compressor", "skin": "stock"})).unwrap();
    h.run_steps(3);
    assert_eq!(shown(&h), [Display::Graph]);
    let back: UiState = serde_json::from_value(serde_json::to_value(&h.state().ui).unwrap()).unwrap();
    assert_eq!(back.plugin_skins.display("compressor"), Display::Graph);
    assert_eq!(h.state().engine.session().track(track).unwrap().mixer.inserts, before);

    // With the keyboard, which is back on the display afterwards.
    h.get_by_role_and_label(Role::Image, "Output level by input level").focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::SHIFT, Key::F10);
    h.run_steps(4);
    // The first entry, Meter, has the focus.
    h.key_press(Key::Enter);
    h.run_steps(4);
    assert_eq!(shown(&h), [Display::Meter]);
    assert!(h.get_by_role_and_label(Role::Image, "Gain reduction").is_focused());
}

/// A display says that it has a menu, so a press opens it.
#[test]
fn enter_and_a_screen_readers_press_open_the_displays_menu() {
    let (mut h, _) = harness_of("compressor", Look::Stock);
    for by_enter in [true, false] {
        let display = h.get_by_role_and_label(Role::Image, "Output level by input level");
        if by_enter {
            display.focus();
            h.run_steps(2);
            h.key_press(Key::Enter);
        } else {
            display.click_accesskit();
        }
        h.run_steps(4);
        assert!(h.get_by_role_and_label(Role::RadioButton, "Meter").is_focused(), "by Enter: {by_enter}");
        h.key_press(Key::Escape);
        h.run_steps(4);
        assert!(h.query_by_role_and_label(Role::RadioButton, "Meter").is_none());
        assert!(h.get_by_role_and_label(Role::Image, "Output level by input level").is_focused());
    }
    assert_eq!(shown(&h), [Display::Graph]);
}

#[test]
fn a_display_is_refused_where_there_is_none_to_pick() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    for wrong in [
        json!({"plugin": "eq_7band", "display": "graph"}),
        json!({"plugin": "de_esser", "display": "graph"}),
        json!({"plugin": "compressor", "display": "dial"}),
        json!({"display": "meter"}),
    ] {
        assert!(app.run("ui.plugin_display", wrong.clone()).is_err(), "{wrong}");
    }
    assert_eq!(app.ui.plugin_skins, Default::default());
}

/// Works `controls` one after the other with the keyboard: a menu's button, then its entries.
fn press(h: &mut Harness<'_, SoundApp>, controls: &[&str]) {
    for control in controls {
        h.get_by_label(control).focus();
        h.run_steps(2);
        h.key_press(Key::Enter);
        h.run_steps(4);
    }
}

#[test]
fn the_skin_menu_picks_a_look_for_every_plugin_of_the_kind() {
    let (mut h, track) = harness(Look::Metal);
    h.state_mut().run("ui.plugin_skin", json!({"plugin": "eq_7band", "skin": "preferences"})).unwrap();
    let session = h.state().engine.session_arc();
    h.run_steps(2);

    let before = knobs(&h);
    press(&mut h, &["More", "Skin", "Stock"]);
    let skins = |h: &Harness<'_, SoundApp>| ["eq_7band", "compressor"].map(|kind| h.state().ui.plugin_skins.of(kind));
    assert_eq!(skins(&h), [Look::Stock, Look::Metal]);
    // The menu and the names beside it leave the window as wide as it was.
    assert_eq!(knobs(&h), before);
    // An EQ 7-Band on another track opens in it too.
    let other = h.state().engine.session().tracks[1].id;
    h.state_mut().ui.plugin_windows = vec![(track, SLOT)];
    h.state_mut().run("mix.insert", json!({"track": other.0, "slot": SLOT, "plugin": "eq_7band"})).unwrap();
    h.state_mut().ui.plugin_windows = vec![(other, SLOT)];
    h.run_steps(3);

    // The look for all kinds shows again once the kind has none of its own.
    h.state_mut().run("ui.plugin_skin", json!({"skin": "flat"})).unwrap();
    h.run_steps(2);
    assert_eq!(skins(&h), [Look::Stock, Look::Flat]);
    press(&mut h, &["More", "Skin", "Same as Preferences (Flat)"]);
    assert_eq!(skins(&h), [Look::Flat, Look::Flat]);
    assert_eq!(session.tracks[0].mixer.inserts, h.state().engine.session().tracks[0].mixer.inserts);
}

#[test]
fn looks_are_kept_with_the_settings_and_not_in_the_session() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.engine.mark_clean();
    app.run("ui.plugin_skin", json!({"plugin": "eq_7band", "skin": "hardware"})).unwrap();
    assert!(!app.engine.is_dirty());
    let mut saved = serde_json::to_value(&app.ui).unwrap();
    let back: UiState = serde_json::from_value(saved.clone()).unwrap();
    assert_eq!((back.plugin_skins.of("eq_7band"), back.plugin_skins.of("compressor")), (Look::Hardware, Look::Metal));

    // A look this version doesn't have leaves the other settings alone and shows as the usual one.
    saved["plugin_skins"] = json!({"all": "stock", "kinds": {"eq_7band": "from_later"}});
    saved["undo_levels"] = json!(7);
    let back: UiState = serde_json::from_value(saved.clone()).unwrap();
    assert_eq!((back.plugin_skins.of("eq_7band"), back.undo_levels), (Look::Stock, 7));

    // Nor does one that can't be read at all.
    for damaged in [json!({"all": 5, "kinds": {"eq_7band": {"look": "flat"}, "compressor": "stock"}}), json!({"kinds": []}), json!("flat")] {
        saved["plugin_skins"] = damaged.clone();
        let back: UiState = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!((back.plugin_skins.of("eq_7band"), back.undo_levels), (Look::Metal, 7), "{damaged}");
    }
}

#[test]
fn a_look_is_refused_where_there_is_none() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    for wrong in [json!({"plugin": "gain", "skin": "flat"}), json!({"skin": "wood"}), json!({"skin": "preferences"}), json!({"skin": 1})] {
        assert!(app.run("ui.plugin_skin", wrong.clone()).is_err(), "{wrong}");
    }
    assert_eq!(app.ui.plugin_skins, Default::default());
}

#[test]
fn preferences_leave_a_look_from_a_later_version_alone() {
    let (mut h, _) = harness(Look::Stock);
    let later = json!({"all": "from_later", "kinds": {}});
    h.state_mut().run("ui.set", json!({"plugin_skins": later})).unwrap();
    h.state_mut().run("setup.preferences", json!({"value": true})).unwrap();
    h.run_steps(6);
    h.get_by_label("OK").click();
    h.run_steps(4);
    assert!(!h.state().ui.show_preferences);
    assert_eq!(serde_json::to_value(&h.state().ui.plugin_skins).unwrap(), later);
}

/// Whether a picture of a skin is drawn.
fn shows_pictures(h: &Harness<'_, SoundApp>) -> bool {
    let textures = h.ctx.tex_manager();
    let textures = textures.read();
    let mut drawn = h.output().shapes.iter().map(|shape| shape.shape.texture_id());
    drawn.any(|id| textures.meta(id).is_some_and(|texture| texture.name.contains("skins")))
}

/// The pictures of a look nobody has open leave the graphics card after a while, not at once. The ones on show stay.
#[test]
fn the_pictures_of_a_look_go_once_no_window_has_it() {
    let (mut h, _) = harness(Look::Metal);
    let held = |h: &Harness<'_, SoundApp>| {
        let textures = h.ctx.tex_manager();
        let textures = textures.read();
        textures.allocated().filter(|(_, t)| t.name.contains("skins")).map(|(_, t)| t.bytes_used()).sum::<usize>()
    };
    let later = |h: &mut Harness<'_, SoundApp>| {
        h.input_mut().time = Some(h.ctx.input(|i| i.time) + 3600.0);
        h.run_steps(2);
    };
    let metal = held(&h);
    assert!(metal > 0);
    later(&mut h);
    assert!(shows_pictures(&h));
    assert_eq!(held(&h), metal, "on show");

    h.state_mut().run("ui.plugin_skin", json!({"plugin": "eq_7band", "skin": "stock"})).unwrap();
    h.run_steps(3);
    assert_eq!(held(&h), metal, "at hand for a change back");
    later(&mut h);
    assert_eq!(held(&h), 0);
}

/// The buttons end where the panels below them do, whatever the preset is called, and the window keeps its size.
#[test]
fn the_top_rows_buttons_stay_inside_a_window_that_keeps_its_size() {
    let (mut h, track) = harness(Look::Stock);
    let window = |h: &Harness<'_, SoundApp>| h.ctx.memory(|m| m.area_rect(soundcraft_ui_egui::plugin_windows::window_id((track, SLOT)))).unwrap();
    let first = window(&h);
    for preset in
        ["Mine", "A preset with a name that is far too long to stand beside the buttons of any plugin window there is, and then some, and more"]
    {
        h.state_mut().engine.session_mut().track_mut(track).unwrap().mixer.inserts[SLOT].as_mut().unwrap().preset = preset.into();
        h.run_steps(20);
        assert_eq!(window(&h).size().round(), first.size().round(), "{preset}");
        for name in [", Presets", "Save", "More"] {
            let button = h.get_by(|n| n.role() == Role::Button && n.label().is_some_and(|l| l.ends_with(name))).rect();
            assert!(first.contains_rect(button), "{preset}: {name} at {button} in {first}");
        }
    }
}

/// The window opens as high as its controls, so the wheel over them moves nothing.
#[test]
fn the_panels_have_nothing_to_scroll() {
    for look in Look::ALL {
        let (mut h, _) = harness(look);
        let before = knobs(&h);
        let over = h.get_by_label("Bell, LF Type").rect().center();
        h.event(egui::Event::PointerMoved(over));
        h.run_steps(1);
        let delta = vec2(0.0, -60.0);
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(12);
        assert_eq!(knobs(&h), before, "{look:?}");
    }
}

/// Picking the look Preferences shows saves it, also where it only stands in for one this version doesn't know.
#[test]
fn preferences_save_the_look_they_already_show() {
    let (mut h, _) = harness(Look::Stock);
    h.state_mut().run("ui.set", json!({"plugin_skins": {"all": "from_later", "kinds": {}}})).unwrap();
    h.state_mut().run("setup.preferences", json!({"value": true})).unwrap();
    h.run_steps(6);
    h.get_by_role_and_label(Role::ComboBox, "Plugin Skin").click();
    h.run_steps(4);
    h.get_by_role_and_label(Role::ListBoxOption, "Metal").click();
    h.run_steps(4);
    h.get_by_label("OK").click();
    h.run_steps(4);
    assert_eq!(serde_json::to_value(&h.state().ui.plugin_skins).unwrap()["all"], "metal");
}

#[test]
fn escape_closes_the_skin_menu_and_gives_the_more_button_the_focus() {
    let (mut h, _) = harness(Look::Stock);
    press(&mut h, &["More", "Skin"]);
    h.get_by_label("Hardware").focus();
    h.run_steps(2);
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("Hardware").is_none());
    assert!(h.get_by_label("More").is_focused());
}

#[test]
fn the_more_button_says_it_opens_a_menu() {
    let (mut h, _) = harness(Look::Stock);
    let open = |h: &Harness<'_, SoundApp>| h.get_by_role_and_label(Role::Button, "More").accesskit_node().data().is_expanded();
    assert_eq!(open(&h), Some(false));
    h.get_by_label("More").click();
    h.run_steps(3);
    assert_eq!(open(&h), Some(true));
}

/// The header is the same in every look, and the window as wide in every language and after it.
#[test]
fn the_header_stays_as_it_is_in_every_look_and_language() {
    let (mut h, track) = harness(Look::Stock);
    let window = |h: &Harness<'_, SoundApp>| h.ctx.memory(|m| m.area_rect(soundcraft_ui_egui::plugin_windows::window_id((track, SLOT)))).unwrap();
    let first = window(&h).width().round();
    for language in ["pt-BR", "fi", "en"] {
        h.state_mut().run("ui.language", json!({"language": language})).unwrap();
        h.run_steps(12);
        assert_eq!(window(&h).width().round(), first, "{language}");
    }
    let places = Look::ALL.map(|look| {
        h.state_mut().run("ui.plugin_skin", json!({"plugin": "eq_7band", "skin": look.id()})).unwrap();
        h.run_steps(6);
        ["Bypass", "Save", "Copy", "More", "Close window"].map(|name| h.get_by_role_and_label(Role::Button, name).rect().round())
    });
    assert!(places.iter().all(|place| *place == places[0]), "{places:?}");
}

/// The pictures come in while the window is in use: a band's disc on the graph stays under the pointer then.
#[test]
fn the_graph_stays_in_place_as_the_pictures_come_in() {
    let (mut h, _) = harness(Look::Stock);
    h.state_mut().run("ui.plugin_skin", json!({"plugin": "eq_7band", "skin": "metal"})).unwrap();
    h.run_steps(1);
    let disc = |h: &Harness<'_, SoundApp>| h.get_by_label("LMF").rect();
    let first = disc(&h);
    for _ in 0..1200 {
        if shows_pictures(&h) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        h.run_steps(1);
    }
    assert!(shows_pictures(&h));
    h.run_steps(2);
    assert_eq!(disc(&h), first);
}
