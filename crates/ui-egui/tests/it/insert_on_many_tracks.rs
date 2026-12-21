//! #2235: a plugin chosen from an insert's menu with Alt+Shift held goes in the same slot on the
//! selected tracks, with Alt on every track; the status line, a live region, says how many
//! took it and why the others didn't.

use egui::accesskit::{Live, Role};
use egui::{Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_model::Insert;
use soundcraft_ui_egui::shortcuts::display_shortcut;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

const NAMES: [&str; 3] = ["Vox", "Gtr", "Bass"];

/// Vox and Gtr selected (Gtr's slot A taken), Bass not.
fn harness() -> Harness<'static, SoundApp> {
    let mut engine = soundcraft_engine::Engine::default();
    for name in NAMES {
        engine.execute("track.new", &json!({"name": name})).unwrap();
    }
    let s = engine.session_mut();
    let id = |s: &soundcraft_model::Session, name: &str| s.track_by_name(name).unwrap().id;
    let (vox, gtr) = (id(s, "Vox"), id(s, "Gtr"));
    s.track_mut(gtr).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
    s.edit.selected_tracks = vec![vox, gtr];
    build(engine, 1400.0)
}

/// The Mix window over `engine`, `width` points wide.
fn build(engine: soundcraft_engine::Engine, width: f32) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(engine, None, Services::default());
    app.ui.window = MainWindow::Mix;
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(width, 1000.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        },
        app,
    );
    h.run_steps(4);
    h
}

fn effect() -> &'static soundcraft_dsp::PluginInfo {
    soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument && p.id != "gain").unwrap()
}

/// Opens the quick menu of Vox's empty slot A (a right-click; a click opens the slot panel) and picks `plugin` with
/// `mods` held.
fn pick_on_vox(h: &mut Harness<SoundApp>, plugin: &soundcraft_dsp::PluginInfo, mods: Modifiers) {
    h.get_by_label("Insert A for Vox").click_secondary();
    h.run_steps(3);
    h.get_by_label(&format!("{:?}", plugin.category)).hover();
    h.run_steps(3);
    h.get_by_label(plugin.name).click_modifiers(mods);
    h.run_steps(3);
}

fn slot_a(h: &Harness<SoundApp>) -> Vec<Option<String>> {
    let s = h.state().engine.session();
    NAMES.iter().map(|n| s.track_by_name(n).unwrap().mixer.inserts[0].as_ref().map(|i| i.plugin.clone())).collect()
}

#[test]
fn alt_shift_inserts_on_the_selected_tracks_and_says_what_it_skipped() {
    let plugin = effect();
    let mut h = harness();
    pick_on_vox(&mut h, plugin, Modifiers::ALT | Modifiers::SHIFT);
    assert_eq!(slot_a(&h), [Some(plugin.id.to_string()), Some("gain".into()), None]);
    assert!(h.state().ui.plugin_windows.is_empty(), "inserting on many tracks opened a window");
    let status = h.state().ui.status.clone();
    assert!(status.contains("1 track") && status.contains("1 skipped") && status.contains("slot in use"), "{status}");
    let spoken = h
        .query_all_by_role(Role::Status)
        .any(|n| n.accesskit_node().label().is_some_and(|l| l == status) && n.accesskit_node().live() == Live::Polite);
    assert!(spoken, "the summary is not in a polite live region");
    assert!(painted(&h, &status), "the Mix window doesn't show the summary");
}

/// Whether some painted text in the last frame holds `text`.
fn painted(h: &Harness<SoundApp>, text: &str) -> bool {
    h.output().shapes.iter().any(|c| matches!(&c.shape, egui::Shape::Text(t) if t.galley.text().contains(text)))
}

/// The picker, where focus starts, says how to reach more tracks too.
#[test]
fn the_picker_search_describes_the_modifiers() {
    let mut h = harness();
    h.get_by_label("Insert A for Vox").click_secondary();
    h.run_steps(3);
    let mac = h.ctx.os().is_mac();
    let (selected, all) = (display_shortcut("Alt+Shift", mac), display_shortcut("Alt", mac));
    let described = h.query_all_by_role(Role::TextInput).any(|n| {
        n.accesskit_node().description().is_some_and(|d| {
            d.contains(&format!("{selected} while choosing")) && d.contains(&format!("{all} on all tracks")) && d.contains("selected tracks")
        })
    });
    assert!(described, "the picker's search field doesn't name both shortcuts");
}

/// At the narrowest Mix window (480 points, as the separate window allows), a long summary wraps
/// instead of running past the edge, so every skip reason stays on screen.
#[test]
fn a_long_summary_stays_inside_a_narrow_mix_window() {
    const WIDTH: f32 = 480.0;
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"name": "Vox"})).unwrap();
    let mut h = build(engine, WIDTH);
    let summary = "Inserted Compressor/Limiter on 1 track; 3 skipped: slot in use (1), no inserts on this kind of track (1), no free insert slot (1)";
    h.state_mut().ui.status = summary.to_string();
    h.run_steps(3);
    let shapes = text_shapes(&h, summary);
    assert_eq!(shapes.len(), 1, "the summary is drawn once");
    let (rect, clip, _) = &shapes[0];
    assert!(rect.max.x <= WIDTH, "the summary runs past the window: {rect:?}");
    assert!(clip.contains_rect(*rect), "the summary is clipped: {rect:?} in {clip:?}");
}

/// Each painted text holding `text`: its extent, its clip rectangle and its layout.
fn text_shapes(h: &Harness<SoundApp>, text: &str) -> Vec<(egui::Rect, egui::Rect, std::sync::Arc<egui::Galley>)> {
    h.output()
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::Shape::Text(t) if t.galley.text().contains(text) => Some((t.visual_bounding_rect(), c.clip_rect, t.galley.clone())),
            _ => None,
        })
        .collect()
}

/// A rebuilt font atlas (new text options, or a full one cleared) moves every glyph, so the Mix
/// summary is laid out again rather than painted from a layout made against the old atlas.
#[test]
fn the_mix_summary_is_laid_out_again_when_the_font_atlas_is_rebuilt() {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"name": "Vox"})).unwrap();
    let mut h = build(engine, 800.0);
    let summary = "Inserted Compressor/Limiter on 1 track";
    h.state_mut().ui.status = summary.to_string();
    h.run_steps(2);
    let before = text_shapes(&h, summary).remove(0).2;
    h.ctx.all_styles_mut(|s| s.visuals.text_options.font_hinting = !s.visuals.text_options.font_hinting);
    h.run_steps(2);
    let after = text_shapes(&h, summary).remove(0).2;
    assert!(!std::sync::Arc::ptr_eq(&before, &after), "the summary was painted from a layout made before the atlas was rebuilt");
}

/// In the Edit window at its narrowest, a long session name doesn't push the summary off the
/// status line: the line wraps and the bar grows to hold it.
#[test]
fn a_long_session_name_leaves_the_edit_summary_on_screen() {
    const WIDTH: f32 = 960.0;
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"name": "Vox"})).unwrap();
    engine.session_mut().name = "W".repeat(200);
    let mut h = build(engine, WIDTH);
    h.state_mut().ui.window = MainWindow::Edit;
    let summary = "Inserted Compressor/Limiter on 1 track; 2 skipped: slot in use (1), no inserts on this kind of track (1)";
    h.state_mut().ui.status = summary.to_string();
    h.run_steps(3);
    let shapes = text_shapes(&h, summary);
    assert_eq!(shapes.len(), 1, "the summary is drawn once");
    let (rect, clip, _) = &shapes[0];
    assert!(rect.max.x <= WIDTH, "the summary runs past the window: {rect:?}");
    assert!(clip.contains_rect(*rect), "the summary is clipped: {rect:?} in {clip:?}");
}

#[test]
fn a_multiline_session_name_stays_a_single_status_caption() {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"name": "Vox"})).unwrap();
    let name = "Mix\nNotes\r\nSession\u{2028}Draft".to_string();
    engine.session_mut().name.clone_from(&name);
    let mut h = build(engine, 960.0);
    h.state_mut().ui.window = MainWindow::Edit;
    h.state_mut().ui.status = "Insert summary".into();
    h.run_steps(3);

    let shapes = text_shapes(&h, "Insert summary");
    assert_eq!(shapes.len(), 1);
    assert!(shapes[0].2.text().contains("Mix Notes  Session Draft"), "only the displayed caption is flattened");
    assert_eq!(h.state().engine.session().name, name);
}

/// With Mix in its own window, the summary is published by one window, not once per window.
#[test]
fn a_detached_mix_window_announces_the_summary_once() {
    let plugin = effect();
    let mut h = harness();
    h.state_mut().ui.mix_separate = true;
    h.run_steps(3);
    pick_on_vox(&mut h, plugin, Modifiers::ALT | Modifiers::SHIFT);
    let status = h.state().ui.status.clone();
    assert!(status.contains("1 track"), "{status}");
    let regions = h.query_all_by_role(Role::Status).filter(|n| n.accesskit_node().label().is_some_and(|l| l == status)).count();
    assert_eq!(regions, 1, "the summary is published by more than one window");
}

/// The same result twice is heard twice: the second makes a new live region, not an unchanged one.
#[test]
fn the_same_summary_twice_is_announced_twice() {
    let plugin = effect();
    let mut h = harness();
    // Every selected track's slot A taken, so each pick changes nothing and says the same thing.
    let vox = h.state().engine.session().track_by_name("Vox").unwrap().id;
    h.state_mut().engine.session_mut().track_mut(vox).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
    h.run_steps(2);
    let mut regions = Vec::new();
    for _ in 0..2 {
        h.get_by_label("Insert A for Vox").click_secondary();
        h.run_steps(3);
        h.get_by_label("Replace").hover();
        h.run_steps(3);
        h.get_by_label(&format!("{:?}", plugin.category)).hover();
        h.run_steps(3);
        h.get_by_label(plugin.name).click_modifiers(Modifiers::ALT | Modifiers::SHIFT);
        h.run_steps(3);
        let status = h.state().ui.status.clone();
        let node =
            h.query_all_by_role(Role::Status).find(|n| n.accesskit_node().label().is_some_and(|l| l == status)).map(|n| n.accesskit_node().id());
        regions.push((status, node.expect("the summary is not in a live region")));
    }
    assert_eq!(regions[0].0, regions[1].0);
    assert_ne!(regions[0].1, regions[1].1, "the repeated summary reuses the last live region");
}

#[test]
fn alt_inserts_on_every_track() {
    let plugin = effect();
    let mut h = harness();
    pick_on_vox(&mut h, plugin, Modifiers::ALT);
    assert_eq!(slot_a(&h), [Some(plugin.id.to_string()), Some("gain".into()), Some(plugin.id.to_string())]);
    assert!(h.state_mut().engine.undo(), "nothing to undo");
    assert_eq!(slot_a(&h), [None, Some("gain".into()), None], "one undo didn't take back every insert");
}

/// From the keyboard: type a search, then Alt+Shift+Enter picks the match for the selected tracks.
#[test]
fn alt_shift_enter_in_the_search_inserts_on_the_selected_tracks() {
    let plugin = effect();
    let mut h = harness();
    h.get_by_label("Insert A for Bass").click_secondary();
    h.run_steps(3);
    h.event(egui::Event::Text(plugin.name.into()));
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::ALT | Modifiers::SHIFT, egui::Key::Enter);
    h.run_steps(3);
    // Bass, whose menu it was, takes the match with the selected Vox; Gtr's slot is in use.
    let [vox, gtr, bass] = <[_; 3]>::try_from(slot_a(&h)).unwrap();
    assert!(bass.is_some() && vox == bass, "Vox {vox:?}, Bass {bass:?}");
    assert_eq!(gtr.as_deref(), Some("gain"));
}

/// From the keyboard alone, a used slot's menu opens with Shift+F10 (Enter opens its plugin), and
/// Alt+Shift+Enter in its search inserts on the selected tracks with room in that slot.
#[test]
fn shift_f10_on_a_used_slot_opens_its_picker_from_the_keyboard() {
    let plugin = effect();
    let mut h = harness();
    h.get_by_label("Insert A for Gtr").focus();
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::SHIFT, egui::Key::F10);
    h.run_steps(3);
    h.event(egui::Event::Text(plugin.name.into()));
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::ALT | Modifiers::SHIFT, egui::Key::Enter);
    h.run_steps(3);
    // Gtr's own slot is in use; the selected Vox has room and takes the plugin, Bass isn't selected.
    let [vox, gtr, bass] = <[_; 3]>::try_from(slot_a(&h)).unwrap();
    assert_eq!(vox.as_deref(), Some(plugin.id), "the picker didn't open from the keyboard");
    assert_eq!(gtr.as_deref(), Some("gain"));
    assert_eq!(bass, None);
}

/// The slot that opens the menu tells screen readers about both modifiers.
#[test]
fn the_slot_describes_the_modifiers() {
    let h = harness();
    let slot = h.get_by_label("Insert A for Vox");
    let description = slot.accesskit_node().description().unwrap_or_default().to_string();
    assert!(description.contains("selected tracks") && (description.contains("Alt") || description.contains('⌥')), "{description:?}");
    assert!(description.contains("all tracks"), "{description:?}");
}
