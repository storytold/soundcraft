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

/// Opens Vox's empty slot A and picks `plugin` with `mods` held.
fn pick_on_vox(h: &mut Harness<SoundApp>, plugin: &soundcraft_dsp::PluginInfo, mods: Modifiers) {
    h.get_by_label("Insert A for Vox").click();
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
    h.get_by_label("Insert A for Vox").click();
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
    let shapes: Vec<egui::Rect> = h
        .output()
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::Shape::Text(t) if t.galley.text() == summary => Some(t.visual_bounding_rect()),
            _ => None,
        })
        .collect();
    assert_eq!(shapes.len(), 1, "the summary is drawn once");
    assert!(shapes[0].max.x <= WIDTH, "the summary runs past the window: {:?}", shapes[0]);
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
    h.get_by_label("Insert A for Bass").click();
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

/// The slot that opens the menu tells screen readers about both modifiers.
#[test]
fn the_slot_describes_the_modifiers() {
    let h = harness();
    let slot = h.get_by_label("Insert A for Vox");
    let description = slot.accesskit_node().description().unwrap_or_default().to_string();
    assert!(description.contains("selected tracks") && (description.contains("Alt") || description.contains('⌥')), "{description:?}");
    assert!(description.contains("all tracks"), "{description:?}");
}
