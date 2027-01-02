//! #2242: a click on a used insert shows its plugin in one reusable window, replacing what it
//! showed; a second click on that insert closes it; Shift-click keeps an extra window; a kept
//! window's insert brings it to the front; a toggle in each window swaps the roles; and the
//! `window.plugin*` commands do what the clicks do.

use egui::{Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::{Value, json};
use soundcraft_model::TrackId;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

/// Vox and Gtr, each with a built-in effect in inserts A and B.
fn engine() -> soundcraft_engine::Engine {
    // Its window is a plain parameter list, under a title that says which window it is.
    let fx = "saturator";
    let mut engine = soundcraft_engine::Engine::default();
    for name in ["Vox", "Gtr"] {
        engine.execute("track.new", &json!({"name": name})).unwrap();
        for slot in 0..2 {
            engine.execute("mix.insert", &json!({"track": name, "slot": slot, "plugin": fx})).unwrap();
        }
    }
    engine
}

fn harness() -> Harness<'static, SoundApp> {
    // A lookup of a hosted plugin id scans the plugin folders: only the test ones, never the
    // machine's installed plugins (some crash or never let a test process exit once loaded).
    soundcraft_clap_host::set_system_folders(false);
    soundcraft_vst3_host::set_system_folders(false);
    let mut app = SoundApp::new(engine(), None, Services::default());
    app.ui.window = MainWindow::Mix;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

fn track(h: &Harness<SoundApp>, name: &str) -> TrackId {
    h.state().engine.session().track_by_name(name).unwrap().id
}

fn click(h: &mut Harness<SoundApp>, slot: &str, mods: Modifiers) {
    h.get_by_label(slot).click_modifiers(mods);
    h.run_steps(4);
}

fn open(h: &Harness<SoundApp>) -> Vec<(TrackId, usize)> {
    h.state().ui.plugin_windows.clone()
}

/// The open plugin window whose title names this track and slot, and its title.
fn title(h: &Harness<SoundApp>, place: &str) -> Option<String> {
    h.query_all_by_label_contains(place).filter_map(|n| n.accesskit_node().label()).find(|l| l.contains(" window"))
}

/// Plugin windows in stacking order, bottom first.
fn stack(h: &Harness<SoundApp>) -> Vec<egui::Id> {
    h.ctx.memory(|m| m.layer_ids().filter(|l| l.order == egui::Order::Middle).map(|l| l.id).collect())
}

fn window_id(t: TrackId, slot: usize) -> egui::Id {
    egui::Id::unique(("plugin", t.0, slot))
}

fn window_rect(h: &Harness<SoundApp>, t: TrackId, slot: usize) -> egui::Rect {
    h.ctx.memory(|m| m.area_rect(window_id(t, slot))).unwrap()
}

/// Drags a window by its title bar.
fn drag_window(h: &mut Harness<SoundApp>, t: TrackId, slot: usize, by: egui::Vec2) {
    let r = window_rect(h, t, slot);
    let from = egui::pos2(r.center().x, r.min.y + 8.0);
    let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.event(egui::Event::PointerMoved(from));
    h.event(button(from, true));
    h.run_steps(2);
    for k in 1..=4 {
        h.event(egui::Event::PointerMoved(from + by * (k as f32 / 4.0)));
        h.run_steps(1);
    }
    h.event(button(from + by, false));
    h.run_steps(3);
}

/// A click shows the plugin in one window: the next click on another insert, on this track or
/// another, shows that plugin in the same window instead of opening another.
#[test]
fn a_click_shows_the_plugin_in_the_one_reusable_window() {
    let mut h = harness();
    let (vox, gtr) = (track(&h, "Vox"), track(&h, "Gtr"));
    // Gtr's A gets the built-in effect with the most parameters in its list, so its window is the
    // tallest. An equalizer and Mod Delay show their own wide view instead of a list.
    let listed = |p: &&&soundcraft_dsp::PluginInfo| !p.is_instrument && p.view().is_none() && p.id != "mod_delay";
    let big = soundcraft_dsp::plugins().iter().filter(listed).max_by_key(|p| p.params.len()).unwrap().id;
    h.state_mut().engine.execute("mix.insert", &json!({"track": "Gtr", "slot": 0, "plugin": big})).unwrap();
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    assert_eq!(open(&h), vec![(vox, 0)]);
    let default = window_rect(&h, vox, 0);
    drag_window(&mut h, vox, 0, vec2(-300.0, 150.0));
    let first = window_rect(&h, vox, 0);
    assert!(first.min.x < default.min.x - 100.0, "the drag moved the window: {default:?} → {first:?}");
    click(&mut h, "Insert B for Vox", Modifiers::NONE);
    assert_eq!(open(&h), vec![(vox, 1)], "the window shows B instead of A");
    click(&mut h, "Insert A for Gtr", Modifiers::NONE);
    assert_eq!(open(&h), vec![(gtr, 0)], "and then Gtr's A");
    let now = window_rect(&h, gtr, 0);
    assert!((now.min - first.min).length() < 1.0, "the window stays where it was moved to: {first:?} → {now:?}");
    assert!(now.height() > first.height(), "at the new plugin's own size: {first:?} → {now:?}");
    let t = title(&h, "Gtr · Insert A").expect("the title names the track and slot");
    assert!(t.contains("reusable"), "{t}");
    click(&mut h, "Insert B for Gtr", Modifiers::NONE);
    let small = window_rect(&h, gtr, 1);
    assert!(small.height() < now.height(), "and a smaller plugin's window is smaller again: {now:?} → {small:?}");
}

#[test]
fn space_after_opening_an_insert_plays_without_keeping_the_window() {
    let mut h = harness();
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    for playing in [true, false] {
        assert!(h.get_by_label("Keep this window, Vox · Insert A").is_focused());
        h.key_press(egui::Key::Space);
        h.run_steps(2);
        assert!(title(&h, "Vox · Insert A").unwrap().contains("reusable"), "Space toggled Keep");
        assert_eq!(h.state().is_playing(), playing);
    }
}

/// Clicking the insert the reusable window shows closes it, and focus is back on that insert.
#[test]
fn a_second_click_on_the_shown_insert_closes_it() {
    let mut h = harness();
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    assert!(h.get_by_label("Keep this window, Vox · Insert A").is_focused(), "focus moved into the window");
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    assert!(open(&h).is_empty());
    assert!(h.get_by_label("Insert A for Vox").is_focused(), "focus went back to the insert");
}

/// Shift-click opens a kept window, which later plain clicks leave alone.
#[test]
fn shift_click_keeps_an_extra_window() {
    let mut h = harness();
    let (vox, gtr) = (track(&h, "Vox"), track(&h, "Gtr"));
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    click(&mut h, "Insert A for Gtr", Modifiers::SHIFT);
    click(&mut h, "Insert B for Vox", Modifiers::NONE);
    let mut windows = open(&h);
    windows.sort_by_key(|w| (w.0.0, w.1));
    let mut want = vec![(gtr, 0), (vox, 1)];
    want.sort_by_key(|w| (w.0.0, w.1));
    assert_eq!(windows, want, "Gtr's kept window stayed while the reusable one moved to Vox B");
    assert!(title(&h, "Gtr · Insert A").unwrap().contains("kept"));
    click(&mut h, "Insert A for Gtr", Modifiers::NONE);
    assert!(open(&h).contains(&(gtr, 0)), "a plain click doesn't close a kept window");
}

/// A click on a kept window's insert brings that window to the front and focus into it.
#[test]
fn clicking_a_kept_insert_brings_its_window_forward() {
    let mut h = harness();
    let (vox, gtr) = (track(&h, "Vox"), track(&h, "Gtr"));
    click(&mut h, "Insert A for Gtr", Modifiers::SHIFT);
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    let above = |h: &Harness<SoundApp>, a: egui::Id, b: egui::Id| {
        let s = stack(h);
        s.iter().position(|l| *l == a) > s.iter().position(|l| *l == b)
    };
    assert!(above(&h, window_id(vox, 0), window_id(gtr, 0)), "the newer window is in front");
    click(&mut h, "Insert A for Gtr", Modifiers::NONE);
    assert_eq!(open(&h).len(), 2, "nothing was replaced or closed");
    assert!(above(&h, window_id(gtr, 0), window_id(vox, 0)), "the kept window came to the front");
    assert!(h.get_by_label("Keep this window, Gtr · Insert A").is_focused());
}

/// The toggle in a kept window makes it the reusable one, and the old reusable window kept.
#[test]
fn the_keep_toggle_swaps_the_roles() {
    let mut h = harness();
    let (vox, gtr) = (track(&h, "Vox"), track(&h, "Gtr"));
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    click(&mut h, "Insert A for Gtr", Modifiers::SHIFT);
    h.get_by_label("Keep this window, Gtr · Insert A").click();
    h.run_steps(4);
    assert!(title(&h, "Gtr · Insert A").unwrap().contains("reusable"));
    assert!(title(&h, "Vox · Insert A").unwrap().contains("kept"));
    click(&mut h, "Insert B for Vox", Modifiers::NONE);
    let windows = open(&h);
    assert!(windows.contains(&(vox, 0)) && windows.contains(&(vox, 1)) && !windows.contains(&(gtr, 0)), "{windows:?}");
}

/// The commands do what the clicks do and say each window's role.
#[test]
fn the_commands_match_the_clicks() {
    let mut h = harness();
    let (vox, gtr) = (track(&h, "Vox"), track(&h, "Gtr"));
    let run = |h: &mut Harness<SoundApp>, id: &str, p: Value| {
        let r = h.state_mut().run(id, p);
        h.run_steps(3);
        r
    };
    let r = run(&mut h, "window.plugin", json!({"track": "Vox", "slot": "a"})).unwrap();
    assert_eq!(r["window"], "reusable");
    let r = run(&mut h, "window.plugin", json!({"track": "Gtr", "slot": 0})).unwrap();
    assert_eq!((r["window"].as_str(), r["replaced"]["track"].as_u64()), (Some("reusable"), Some(vox.0)));
    assert_eq!(open(&h), vec![(gtr, 0)]);
    let r = run(&mut h, "window.plugin", json!({"track": "Vox", "slot": 1, "keep": true})).unwrap();
    assert_eq!(r["window"], "kept");
    assert_eq!(r["windows"].as_array().map(Vec::len), Some(2));
    let r = run(&mut h, "window.plugin_keep", json!({"track": "Vox", "slot": "b", "kept": false})).unwrap();
    assert_eq!(r["window"], "reusable");
    assert!(title(&h, "Gtr · Insert A").unwrap().contains("kept"), "the window shows the command's change");
    let r = run(&mut h, "window.plugin_close", json!({"track": "Gtr", "slot": 0})).unwrap();
    assert_eq!(r["closed"], true);
    assert_eq!(open(&h), vec![(vox, 1)]);
    assert!(run(&mut h, "window.plugin", json!({"track": "Vox", "slot": 5})).is_err(), "an empty slot has no window");
    assert!(run(&mut h, "window.plugin_keep", json!({"track": "Gtr", "slot": 0, "kept": true})).is_err(), "nor a closed one a role");
}

/// A plugin's own editor, faked: open or not.
struct Editor(std::sync::Arc<std::sync::atomic::AtomicBool>);

/// A hosted editor can remain created after its window is hidden.
struct HiddenEditor(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl soundcraft_dsp::PluginEditor for HiddenEditor {
    fn open(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn close(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Relaxed);
    }
    fn is_open(&self) -> bool {
        false
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        Vec::new()
    }
}

impl soundcraft_dsp::PluginEditor for Editor {
    fn open(&mut self) -> Result<(), String> {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }
    fn close(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Relaxed);
    }
    fn is_open(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        Vec::new()
    }
}

/// A plugin's own editor goes with its slot's window: it closes when the reusable window moves on
/// to another insert, and when the window is closed.
#[test]
fn a_plugins_own_editor_closes_with_its_window() {
    let mut h = harness();
    let vox = track(&h, "Vox");
    let player = soundcraft_playback::Player::new(std::sync::Arc::new(h.state().engine.session().clone()));
    let flags: Vec<_> = (0..2).map(|_| std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false))).collect();
    for (slot, flag) in flags.iter().enumerate() {
        player.set_editor(vox, slot, Box::new(Editor(flag.clone())));
    }
    h.state_mut().set_player(Some(player));
    let is_open = |slot: usize| flags[slot].load(std::sync::atomic::Ordering::Relaxed);
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    h.state().player().unwrap().open_editor(vox, 0).unwrap();
    click(&mut h, "Insert B for Vox", Modifiers::NONE);
    assert!(!is_open(0), "A's editor closed when the reusable window moved on to B");
    h.state().player().unwrap().open_editor(vox, 1).unwrap();
    click(&mut h, "Insert B for Vox", Modifiers::NONE);
    assert!(!is_open(1), "B's editor closed with its window");
    // Hide All Floating Windows closes the windows and the editors that belong to them.
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    h.state().player().unwrap().open_editor(vox, 0).unwrap();
    h.state_mut().run("window.hide_floating", json!({})).unwrap();
    h.run_steps(4);
    assert!(open(&h).is_empty());
    assert!(!is_open(0), "A's editor closed with the hidden windows");
    assert!(h.get_by_label("Insert A for Vox").is_focused(), "focus went back to the insert");
}

/// A click that shows a plugin in a window opens its own editor with it, so reopening a closed
/// window does not need a second click (#2683).
#[test]
fn showing_a_plugin_window_opens_its_own_editor() {
    let mut h = harness();
    let vox = track(&h, "Vox");
    let player = soundcraft_playback::Player::new(std::sync::Arc::new(h.state().engine.session().clone()));
    let flags: Vec<_> = (0..2).map(|_| std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false))).collect();
    for (slot, flag) in flags.iter().enumerate() {
        player.set_editor(vox, slot, Box::new(Editor(flag.clone())));
    }
    h.state_mut().set_player(Some(player));
    let is_open = |slot: usize| flags[slot].load(std::sync::atomic::Ordering::Relaxed);
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    assert!(is_open(0), "the first click opened A's editor");
    // Closing the window closes the editor; the next click opens both again.
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    assert!(!is_open(0) && open(&h).is_empty());
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    assert!(is_open(0), "reopening A opened its editor");
    // The reusable window moving on to B closes A's editor and opens B's.
    click(&mut h, "Insert B for Vox", Modifiers::NONE);
    assert!(!is_open(0) && is_open(1));
    // A kept window opens its editor too.
    click(&mut h, "Insert A for Vox", Modifiers::SHIFT);
    assert!(is_open(0), "a kept window opened A's editor");
}

/// An editor that can stand in another window, and the window it was in when it opened.
#[derive(Default)]
struct Hosted {
    dock: Option<usize>,
    opened_in: Vec<Option<usize>>,
    open: bool,
}

struct HostedEditor(std::sync::Arc<std::sync::Mutex<Hosted>>);

impl soundcraft_dsp::PluginEditor for HostedEditor {
    fn open(&mut self) -> Result<(), String> {
        let mut editor = self.0.lock().unwrap();
        editor.open = true;
        let dock = editor.dock;
        editor.opened_in.push(dock);
        Ok(())
    }
    fn close(&mut self) {
        self.0.lock().unwrap().open = false;
    }
    fn is_open(&self) -> bool {
        self.0.lock().unwrap().open
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        Vec::new()
    }
    fn dock(&mut self, dock: Option<&soundcraft_dsp::Dock>) {
        self.0.lock().unwrap().dock = dock.map(|d| d.window);
    }
    fn docked(&self) -> Option<soundcraft_dsp::Docked> {
        let editor = self.0.lock().unwrap();
        (editor.open && editor.dock.is_some()).then_some(soundcraft_dsp::Docked { width: 400, height: 200, resizable: false })
    }
}

/// A plugin's own editor opens inside the slot's window, never in one beside it (#2689). Without a window to go in, it
/// opens in its own rather than not at all.
#[test]
fn a_plugins_own_editor_opens_inside_its_window() {
    for (window, wanted) in [(Some(7), Some(7)), (None, None)] {
        let mut h = harness();
        let vox = track(&h, "Vox");
        let player = soundcraft_playback::Player::new(std::sync::Arc::new(h.state().engine.session().clone()));
        let editor = std::sync::Arc::new(std::sync::Mutex::new(Hosted::default()));
        player.set_editor(vox, 0, Box::new(HostedEditor(editor.clone())));
        h.state_mut().set_player(Some(player));
        h.state_mut().services.native_window = Some(Box::new(move |_| window));
        click(&mut h, "Insert A for Vox", Modifiers::NONE);
        h.run_steps(40);
        assert_eq!(editor.lock().unwrap().opened_in, [wanted]);
        assert_eq!(open(&h), vec![(vox, 0)]);
        h.state_mut().run("window.plugin_close", json!({"track": "Vox", "slot": 0})).unwrap();
        h.run_steps(4);
        assert!(!editor.lock().unwrap().open, "it closes with the window");
    }
}

/// A plugin that can't read its stored settings runs with its defaults. Looking at it is no reason to save those over
/// the settings, which another version of the plugin may read (#3034).
#[test]
fn showing_a_plugin_that_refused_its_settings_keeps_them_in_the_next_save() {
    crate::track_preset_state::install_clap_fixture();
    let mut h = harness();
    let vox = track(&h, "Vox");
    let unreadable = vec![0xff; 16];
    let e = &mut h.state_mut().engine;
    e.execute("mix.insert", &json!({"track": "Vox", "slot": 0, "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
    e.execute("mix.insert_state", &json!({"track": "Vox", "slot": 0, "state": soundcraft_model::b64::encode(&unreadable)})).unwrap();
    let player = soundcraft_playback::Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    let opened = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    player.set_editor(vox, 0, Box::new(Editor(opened.clone())));
    h.state_mut().set_player(Some(player));
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    assert!(!opened.load(std::sync::atomic::Ordering::Relaxed), "its editor waits for the user");
    click(&mut h, "Open Plugin Editor", Modifiers::NONE);
    assert!(opened.load(std::sync::atomic::Ordering::Relaxed));
    let dir = std::env::temp_dir().join(format!("soundcraft-refused-settings-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    h.state_mut().run("session.save_as", json!({"path": dir.join("Song.scraft")})).unwrap();
    let kept = h.state().engine.session().track(vox).unwrap().mixer.inserts[0].as_ref().unwrap().state_bytes();
    assert_eq!(kept, Some(unreadable));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A built-in instrument's slot opens its window on a click and closes it on the next, as an
/// insert does; Shift-click keeps it.
#[test]
fn an_instrument_slot_reuses_and_closes_its_window() {
    let synth = soundcraft_dsp::plugins().iter().find(|p| p.is_instrument).unwrap().id;
    let mut engine = engine();
    engine.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap();
    engine.execute("mix.instrument", &json!({"track": "Keys", "plugin": synth})).unwrap();
    let mut app = SoundApp::new(engine, None, Services::default());
    app.ui.window = MainWindow::Mix;
    app.ui.mix_views.push("instruments".into());
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    let keys = (track(&h, "Keys"), soundcraft_mix::INSTRUMENT_SLOT);
    // The slot's name starts with the instrument it shows, then says whose slot it is.
    let click_slot = |h: &mut Harness<SoundApp>, mods: Modifiers| {
        h.get_by_label_contains("Instrument for Keys").click_modifiers(mods);
        h.run_steps(4);
    };
    click_slot(&mut h, Modifiers::NONE);
    assert_eq!(open(&h), vec![keys], "a click opened the instrument's window, not the picker");
    click_slot(&mut h, Modifiers::NONE);
    assert!(open(&h).is_empty(), "the next click closed it");
    click_slot(&mut h, Modifiers::SHIFT);
    assert!(title(&h, "Keys · Instrument").unwrap().contains("kept"));
}

#[test]
fn native_edit_instrument_reuses_the_window_and_focuses_it() {
    use soundcraft_ui_egui::menus::dynamic::{self, Action};

    let synth = soundcraft_dsp::plugins().iter().find(|p| p.is_instrument).unwrap().id;
    let mut engine = soundcraft_engine::Engine::default();
    for name in ["First", "Second", "Kept"] {
        engine.execute("track.new", &json!({"kind":"instrument", "name":name})).unwrap();
        engine.execute("mix.instrument", &json!({"track":name, "plugin":synth})).unwrap();
    }
    let mut app = SoundApp::new(engine, None, Services::default());
    let slot = |app: &SoundApp, name: &str| (app.engine.session().track_by_name(name).unwrap().id, soundcraft_mix::INSTRUMENT_SLOT);
    let (first, second, kept) = (slot(&app, "First"), slot(&app, "Second"), slot(&app, "Kept"));
    let player = soundcraft_playback::Player::new(std::sync::Arc::new(app.engine.session().clone()));
    let editor_open = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    player.set_editor(first.0, first.1, Box::new(Editor(editor_open.clone())));
    app.set_player(Some(player));
    app.show_plugin_window(first, false);
    app.player().unwrap().open_editor(first.0, first.1).unwrap();
    app.show_plugin_window(kept, true);
    app.run("edit.select", json!({"tracks":["Second"]})).unwrap();
    // A newly constructed app has document epoch zero.
    let action = Action::EditInstrument { document: 0, track: second.0 };
    dynamic::run(&mut app, &action);
    assert_eq!(app.ui.plugin_windows, [second, kept]);
    assert_eq!(app.ui.reusable_plugin_window, Some(second));
    assert_eq!(app.ui.plugin_window_focus.into, Some(second));
    assert!(!editor_open.load(std::sync::atomic::Ordering::Relaxed), "the replaced editor closes");
    dynamic::run(&mut app, &action);
    assert_eq!(app.ui.plugin_windows, [second, kept], "reopening does not duplicate windows");
}

#[test]
fn replacing_a_window_destroys_its_hidden_editor() {
    use soundcraft_ui_egui::menus::dynamic::{self, Action};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let synth = soundcraft_dsp::plugins().iter().find(|p| p.is_instrument).unwrap().id;
    let mut engine = soundcraft_engine::Engine::default();
    for name in ["First", "Second"] {
        engine.execute("track.new", &json!({"kind":"instrument", "name":name})).unwrap();
        engine.execute("mix.instrument", &json!({"track":name, "plugin":synth})).unwrap();
    }
    let mut app = SoundApp::new(engine, None, Services::default());
    let slot = |name| (app.engine.session().track_by_name(name).unwrap().id, soundcraft_mix::INSTRUMENT_SLOT);
    let (first, second) = (slot("First"), slot("Second"));
    let player = soundcraft_playback::Player::new(Arc::new(app.engine.session().clone()));
    let created = Arc::new(AtomicBool::new(true));
    player.set_editor(first.0, first.1, Box::new(HiddenEditor(created.clone())));
    app.set_player(Some(player));
    app.show_plugin_window(first, false);
    assert!(!app.player().unwrap().editor_open(first.0, first.1));
    dynamic::run(&mut app, &Action::EditInstrument { document: 0, track: second.0 });
    assert_eq!(app.ui.reusable_plugin_window, Some(second));
    assert!(!created.load(Ordering::Relaxed), "the replaced window's hidden editor was destroyed");
}

/// Closing a window by its title bar's close button puts focus back on the insert it came from,
/// also when it was opened from the insert's menu.
#[test]
fn closing_a_window_returns_focus_to_its_insert() {
    let mut h = harness();
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    h.get_by_label("Close window").click();
    h.run_steps(4);
    assert!(open(&h).is_empty());
    assert!(h.get_by_label("Insert A for Vox").is_focused(), "the close button gave focus back to the insert");

    // A plugin picked from the insert's menu opens its window from there.
    let first = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap();
    let other = soundcraft_dsp::plugins().iter().find(|p| p.category == first.category && p.id != first.id).unwrap();
    h.get_by_label("Insert B for Vox").click_secondary();
    h.run_steps(3);
    h.get_by_label(&format!("{:?}", first.category)).hover();
    h.run_steps(3);
    h.get_by_label(other.name).click();
    h.run_steps(4);
    assert_eq!(open(&h).len(), 1, "the pick opened the window");
    h.get_by_label("Close window").click();
    h.run_steps(4);
    assert!(h.get_by_label("Insert B for Vox").is_focused(), "and from the menu too");
}

/// Two plugins shown in the reusable window before it is drawn again still open where it stood.
#[test]
fn queued_swaps_keep_the_reusable_windows_place() {
    let mut h = harness();
    let gtr = track(&h, "Gtr");
    let vox = track(&h, "Vox");
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    drag_window(&mut h, vox, 0, vec2(-300.0, 150.0));
    let place = window_rect(&h, vox, 0).min;
    for slot in ["b", "a"] {
        let r = h.state_mut().run("window.plugin", json!({"track": if slot == "b" { "Vox" } else { "Gtr" }, "slot": slot}));
        assert!(r.is_ok(), "{r:?}");
    }
    h.run_steps(4);
    let now = window_rect(&h, gtr, 0).min;
    assert!((now - place).length() < 1.0, "the second swap kept the first window's place: {place:?} → {now:?}");
}

/// Making a kept window the reusable one says, where focus is, that the old one is now kept.
#[test]
fn the_window_that_loses_reuse_is_announced() {
    let mut h = harness();
    // Freeze the app clock: a stalled runner must not let the note expire before it is read.
    h.state_mut().advance_test_clock(std::time::Duration::ZERO);
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    click(&mut h, "Insert A for Gtr", Modifiers::SHIFT);
    h.get_by_label("Keep this window, Gtr · Insert A").click();
    h.run_steps(4);
    let said = h.get_by_label_contains("Vox · Insert A is now a kept window");
    assert_eq!(said.accesskit_node().live(), egui::accesskit::Live::Polite);
    // Gtr keeps itself, then Vox becomes reusable again: the old words no longer hold.
    h.get_by_label("Keep this window, Gtr · Insert A").click();
    h.run_steps(4);
    h.get_by_label("Keep this window, Vox · Insert A").click();
    h.run_steps(4);
    assert!(h.query_by_label_contains("is now a kept window").is_none(), "no announcement outlives the roles it spoke of");
}

/// #2635: the note is said once. It does not stay in the window until another window changes.
#[test]
fn the_announcement_goes_after_it_has_been_said() {
    let mut h = harness();
    // Freeze the app clock, so only the time the test asks for passes.
    h.state_mut().advance_test_clock(std::time::Duration::ZERO);
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    click(&mut h, "Insert A for Gtr", Modifiers::SHIFT);
    h.get_by_label("Keep this window, Gtr · Insert A").click();
    h.run_steps(4);
    assert!(h.query_by_label_contains("is now a kept window").is_some(), "it is said when the roles change");
    h.state_mut().advance_test_clock(std::time::Duration::from_secs(1));
    h.run_steps(2);
    assert!(h.query_by_label_contains("is now a kept window").is_some(), "it stays long enough to be heard");
    h.state_mut().advance_test_clock(std::time::Duration::from_secs(60));
    h.run_steps(2);
    assert!(h.query_by_label_contains("is now a kept window").is_none(), "it went once it had been said");
}

/// The note coming and going leaves the windows and their row's controls alone: the controls' ids, so a control
/// keeps its focus, and their place and the windows' rects, so a pointer aimed at More does not land on Bypass.
#[test]
fn the_controls_in_the_announcement_row_keep_their_ids_and_place() {
    let mut h = harness();
    h.state_mut().advance_test_clock(std::time::Duration::ZERO);
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    click(&mut h, "Insert A for Gtr", Modifiers::SHIFT);
    let (vox, gtr) = (track(&h, "Vox"), track(&h, "Gtr"));
    let layout = |h: &Harness<'_, SoundApp>| {
        let controls = ["Bypass", "More"]
            .iter()
            .flat_map(|label| h.get_all_by_label(label).map(|n| (n.accesskit_node().id(), n.rect().min.round())).collect::<Vec<_>>())
            .collect::<Vec<_>>();
        (controls, window_rect(h, vox, 0), window_rect(h, gtr, 0))
    };
    let before = layout(&h);
    assert_eq!(before.0.len(), 4, "both windows show Bypass and More: {:?}", before.0);
    h.get_by_label("Keep this window, Gtr · Insert A").click();
    h.run_steps(4);
    assert!(h.query_by_label_contains("is now a kept window").is_some(), "the note is there");
    assert_eq!(layout(&h), before, "the note moved the controls or a window");
    // The note stands in for the toggle's hover text; the two would lie on top of each other.
    let hover_text = "A kept window stays open";
    h.get_by_label("Keep this window, Gtr · Insert A").hover();
    h.run_steps(60);
    assert!(h.query_by_label_contains(hover_text).is_none(), "the hover text shows over the note");
    h.state_mut().advance_test_clock(std::time::Duration::from_secs(60));
    h.run_steps(2);
    assert!(h.query_by_label_contains("is now a kept window").is_none(), "the note went");
    assert_eq!(layout(&h), before, "the note going moved the controls or a window");
    h.get_by_label("Keep this window, Gtr · Insert A").hover();
    h.run_steps(60);
    assert!(h.query_by_label_contains(hover_text).is_some(), "the hover text is back after the note");
}

/// A slot whose plugin isn't installed has no window to show: the command says so, and the
/// reusable window keeps showing what it showed.
#[test]
fn a_missing_plugin_is_refused_and_the_window_stays() {
    let _hosts = crate::plugin_manager::scanning_hosts();
    let mut h = harness();
    let vox = track(&h, "Vox");
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    h.state_mut().engine.session_mut().track_mut(vox).unwrap().mixer.inserts[1] = Some(soundcraft_model::Insert::new("clap:not.installed"));
    let e = h.state_mut().run("window.plugin", json!({"track": "Vox", "slot": 1})).unwrap_err();
    assert!(e.contains("not installed"), "{e}");
    h.run_steps(3);
    assert_eq!(open(&h), vec![(vox, 0)], "the working window is still shown");
}

/// The commands only the open window runs are the UI's own, so the CLI and headless MCP can say
/// they need it.
#[test]
fn the_window_only_commands_are_ui_commands() {
    for id in soundcraft_engine::cmd::WINDOW_ONLY {
        assert!(soundcraft_ui_egui::menus::UI_COMMANDS.iter().any(|(c, ..)| c == id), "{id}");
    }
}

/// Hide All Floating Windows puts focus back on the insert of the kept window that had it.
#[test]
fn hiding_all_windows_returns_focus_from_a_kept_window() {
    let mut h = harness();
    click(&mut h, "Insert A for Gtr", Modifiers::SHIFT);
    assert!(h.get_by_label("Keep this window, Gtr · Insert A").is_focused());
    let r = h.state_mut().run("window.hide_floating", json!({}));
    assert!(r.is_ok(), "{r:?}");
    h.run_steps(4);
    assert!(open(&h).is_empty());
    assert!(h.get_by_label("Insert A for Gtr").is_focused(), "focus went back to the insert");
}

/// Focus in a window's popup, such as the Presets menu, counts as focus in that
/// window: Hide All puts it back on the window's insert.
#[test]
fn hiding_all_windows_returns_focus_from_a_windows_popup() {
    let mut h = harness();
    click(&mut h, "Insert A for Gtr", Modifiers::SHIFT);
    h.get_by_label("Factory Default, Presets").click();
    h.run_steps(3);
    // The menu's first control.
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Factory Default").focus();
    h.run_steps(3);
    assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, "Factory Default").is_focused());
    let r = h.state_mut().run("window.hide_floating", json!({}));
    assert!(r.is_ok(), "{r:?}");
    h.run_steps(4);
    assert!(open(&h).is_empty());
    assert!(h.get_by_label("Insert A for Gtr").is_focused(), "focus went back to the insert");
}

/// What a plugin's own editor window was told, in order: `true` to step aside, `false` to come back.
struct AsideEditor(Editor, std::sync::Arc<std::sync::Mutex<Vec<bool>>>);

impl soundcraft_dsp::PluginEditor for AsideEditor {
    fn open(&mut self) -> Result<(), String> {
        self.0.open()
    }
    fn close(&mut self) {
        self.0.close();
    }
    fn is_open(&self) -> bool {
        self.0.is_open()
    }
    fn set_aside(&mut self, aside: bool) {
        let mut told = self.1.lock().unwrap();
        if told.last() != Some(&aside) {
            told.push(aside);
        }
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        Vec::new()
    }
}

/// The system keeps a plugin's own window above SoundCraft's, where the questions are drawn: it
/// steps aside while one waits for an answer. The windows that leave the rest usable, and menus, don't move it.
#[test]
fn a_plugins_own_editor_steps_aside_for_a_question() {
    let mut h = harness();
    let player = soundcraft_playback::Player::new(std::sync::Arc::new(h.state().engine.session().clone()));
    let told: Vec<_> = ["Vox", "Gtr"]
        .map(|name| {
            let told = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            player.set_editor(track(&h, name), 0, Box::new(AsideEditor(Editor(Default::default()), told.clone())));
            told
        })
        .into();
    h.state_mut().set_player(Some(player));
    for name in ["Vox", "Gtr"] {
        let t = track(&h, name);
        h.state().player().unwrap().open_editor(t, 0).unwrap();
    }
    h.run_steps(4);
    let steps = |i: usize| told[i].lock().unwrap().clone();
    let ask = |h: &mut Harness<SoundApp>| {
        let vox = track(h, "Vox");
        h.state_mut().run("edit.select", json!({"tracks": [vox.0]})).unwrap();
        let app = h.state_mut();
        assert!(app.dialogs.open_for_command(&app.engine, "track.delete"));
        h.run_steps(4);
    };
    h.state_mut().run("window.memory_locations", json!({})).unwrap();
    h.run_steps(4);
    assert_eq!(steps(0), [false], "a tool window doesn't move it");
    ask(&mut h);
    assert_eq!((steps(0), steps(1)), (vec![false, true], vec![false, true]), "every editor steps aside");
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    assert_eq!((steps(0), steps(1)), (vec![false, true, false], vec![false, true, false]), "and comes back after Cancel");
    ask(&mut h);
    h.get_by_label("Delete").click();
    h.run_steps(4);
    assert!(h.state().engine.session().track_by_name("Vox").is_none());
    assert_eq!(steps(1).last(), Some(&false), "and comes back after a Yes");
    h.state_mut().ui.show_preferences = true;
    h.run_steps(4);
    assert_eq!(steps(1).last(), Some(&true), "Preferences holds the rest back too");
}

/// Bounce in the dialog leads to the progress window: a plugin's own window stays aside from one to the other.
#[test]
fn a_plugins_own_editor_stays_aside_from_the_bounce_question_to_its_progress() {
    let mut h = harness();
    let (vox, told) = (track(&h, "Vox"), std::sync::Arc::new(std::sync::Mutex::new(Vec::new())));
    let player = soundcraft_playback::Player::new(std::sync::Arc::new(h.state().engine.session().clone()));
    player.set_editor(vox, 0, Box::new(AsideEditor(Editor(Default::default()), told.clone())));
    h.state_mut().set_player(Some(player));
    h.state().player().unwrap().open_editor(vox, 0).unwrap();
    h.state_mut().run("edit.select", json!({"start": 0, "end": 48_000 * 600})).unwrap();
    h.run_steps(2);
    told.lock().unwrap().clear();
    let app = h.state_mut();
    assert!(app.dialogs.open_for_command(&app.engine, "file.bounce_mix"));
    if let Some(soundcraft_ui_egui::dialogs::Dialog::Bounce { path, .. }) = &mut app.dialogs.open {
        *path = std::env::temp_dir().join(format!("aside-{}.wav", std::process::id())).to_string_lossy().into_owned();
    }
    h.run_steps(4);
    assert_eq!(*told.lock().unwrap(), [true], "aside for the Bounce dialog");
    h.get_by_label("Bounce").click();
    h.run_steps(4);
    assert!(h.state().bounce.is_some(), "{}", h.state().ui.status);
    let steps = told.lock().unwrap().clone();
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    assert_eq!(steps, [true], "and still aside for its progress");
}
