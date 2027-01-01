//! Settings a plugin changes in its own window without saying so (a preset picked there, say) reach
//! the session, so a crash brings them back: with a real hosted plugin, read as Recover reads it.

use serde_json::json;
use soundcraft_dsp::PluginEditor;
use soundcraft_engine::Engine;
use soundcraft_engine::autosave::recover;
use soundcraft_model::{TrackId, b64};
use soundcraft_playback::Player;
use soundcraft_ui_egui::{Services, SoundApp};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const OLD: f64 = 0.5;
const NEW: f64 = 1.5;

fn state(gain: f64) -> Vec<u8> {
    [gain, 0.0].into_iter().flat_map(f64::to_le_bytes).collect()
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).into_iter().flatten().flatten() {
        let dest = to.join(e.file_name());
        if e.path().is_dir() { copy_dir(&e.path(), &dest) } else { drop(std::fs::copy(e.path(), dest)) }
    }
}

/// A plugin window that reports nothing.
struct Window(Arc<AtomicBool>);

impl PluginEditor for Window {
    fn open(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn close(&mut self) {}
    fn is_open(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        Vec::new()
    }
}

/// A saved song whose plugin has its window open.
struct Song {
    app: SoundApp,
    ctx: egui::Context,
    dir: PathBuf,
    vox: TrackId,
    window: Arc<AtomicBool>,
    /// What the plugin holds now.
    holds: Arc<Mutex<Vec<u8>>>,
}

impl Song {
    fn new(name: &str) -> Song {
        crate::track_preset_state::install_clap_fixture();
        let dir = std::env::temp_dir().join(format!("soundcraft-own-window-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut e = Engine::default();
        for (id, p) in [
            ("track.new", json!({"name": "Vox", "format": "stereo"})),
            ("mix.insert", json!({"track": "Vox", "slot": "a", "plugin": "clap:org.soundcraft.test.gain"})),
            ("mix.insert_state", json!({"track": "Vox", "slot": "a", "state": b64::encode(&state(OLD))})),
            ("session.save_as", json!({"path": dir.join("song.scraft").to_string_lossy()})),
        ] {
            e.execute(id, &p).unwrap();
        }
        let vox = e.session().tracks[0].id;
        let player = Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
        let mut app = SoundApp::new(e, Some(player), Services::default());
        app.autosave_dir = Some(dir.join("Autosave"));
        let window = Arc::new(AtomicBool::new(true));
        let mut song = Song { app, ctx: egui::Context::default(), dir, vox, window, holds: Arc::new(Mutex::new(state(OLD))) };
        song.run(1);
        let holds = Arc::clone(&song.holds);
        song.read_with(move || Some(holds.lock().unwrap().clone()));
        song.app.player().unwrap().set_editor(vox, 0, Box::new(Window(Arc::clone(&song.window))));
        song
    }

    fn read_with(&self, reader: impl FnMut() -> Option<Vec<u8>> + Send + 'static) {
        self.app.player().unwrap().set_state_reader(self.vox, 0, Box::new(reader));
    }

    fn pick(&self, gain: f64) {
        *self.holds.lock().unwrap() = state(gain);
    }

    /// Frames as the desktop window runs them, for this long.
    fn run(&mut self, secs: u32) {
        for _ in 0..secs * 4 {
            self.app.advance_test_clock(Duration::from_millis(250));
            let (ctx, mut raw) = (self.ctx.clone(), egui::RawInput::default());
            self.app.raw_input_hook(&ctx, &mut raw);
            self.app.before_input(&ctx, &raw);
            let _ = ctx.run_logic(&raw, |ctx| self.app.logic(ctx));
        }
    }

    fn modified(&self) -> bool {
        self.app.engine.is_dirty()
    }

    /// Whether a crash now brings back `gain`: a copy of the autosave, since this app still holds its
    /// own. It is written in the background, and copied only once that is done: reading the folder
    /// meanwhile can make the write fail on Windows, and it is tried again only with the next change.
    fn brings_back(&self, gain: f64) -> bool {
        self.app.finish_autosaves().unwrap();
        let copy = self.dir.join("crash");
        let _ = std::fs::remove_dir_all(&copy);
        copy_dir(&self.dir.join("Autosave"), &copy);
        let mut held = None;
        crate::unsaved_work::recover_with(&copy, |left| {
            let mut e = Engine::default();
            recover(&mut e, left).map_err(|e| e.to_string())?;
            held = e.session().track(self.vox).and_then(|t| t.mixer.inserts[0].as_ref()?.state_bytes());
            Ok(())
        });
        held == Some(state(gain))
    }
}

impl Drop for Song {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn a_crash_brings_back_what_was_picked_in_a_plugins_own_window() {
    for recording in [false, true] {
        let mut song = Song::new(if recording { "recording" } else { "saved" });
        // No input device here: the state a running take puts the app in.
        song.app.engine.transport.recording = recording;
        song.run(3);
        assert!(!song.modified(), "opening the window changes nothing");
        song.pick(NEW);
        song.run(15);
        assert!(song.modified(), "it asks to be saved");
        assert!(song.brings_back(NEW), "recording: {recording}");
    }
}

#[test]
fn a_change_made_just_before_the_window_closed_is_kept() {
    let mut song = Song::new("closed");
    song.run(3);
    song.pick(NEW);
    song.window.store(false, Ordering::Relaxed);
    // Closing triggers a read. The confirming read waits longer if the first
    // took longer on this computer. Advance frames until it reaches the song.
    assert!((0..100).any(|_| {
        song.run(5);
        song.modified()
    }));
    song.run(1);
    assert!(song.brings_back(NEW));
}

/// None of these is an edit: the song would ask to be saved without a reason.
#[test]
fn a_saved_song_stays_saved_when_only_its_plugin_moved() {
    let mut song = Song::new("loaded-differently");
    // The plugin gives its settings back in another form than the song has them.
    song.pick(NEW);
    song.run(20);
    assert!(!song.modified(), "as it was when its window opened");

    let mut song = Song::new("never-still");
    let mut n = 0.0;
    song.read_with(move || {
        n += 1.0;
        Some(state(n))
    });
    song.run(30);
    assert!(!song.modified(), "another state at every read");

    let mut song = Song::new("automated");
    for (at, value) in [(0, 0.2), (48_000, 0.8)] {
        song.app.run("automation.set_point", json!({"track": "Vox", "param": "plugin:a:Gain", "at": at, "value": value})).unwrap();
    }
    song.app.run("session.save", json!({})).unwrap();
    song.run(3);
    song.pick(NEW);
    song.run(15);
    assert!(!song.modified(), "moved by the song's own automation");
}

#[test]
fn a_plugin_slow_to_give_its_settings_is_not_asked_during_a_take() {
    let mut song = Song::new("slow");
    let reads = Arc::new(AtomicUsize::new(0));
    let (count, holds) = (Arc::clone(&reads), Arc::clone(&song.holds));
    song.read_with(move || {
        count.fetch_add(1, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(20));
        Some(holds.lock().unwrap().clone())
    });
    song.run(3);
    song.app.engine.transport.recording = true;
    let before = reads.load(Ordering::Relaxed);
    song.pick(NEW);
    song.run(30);
    assert_eq!(reads.load(Ordering::Relaxed), before, "left alone");
    song.app.engine.transport.recording = false;
    // How long it is left alone goes by how long the read really took, which a busy computer stretches.
    assert!((0..100).any(|_| {
        song.run(5);
        song.modified()
    }));
    song.run(1);
    assert!(song.brings_back(NEW), "asked after Stop");
}

/// A refusal comes at once, also from a plugin that is slow to answer: it is still left alone during a take.
#[test]
fn a_slow_plugin_that_refused_is_not_asked_during_a_take() {
    let mut song = Song::new("slow-refused");
    let (reads, refuses) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
    let (count, refuse, holds) = (Arc::clone(&reads), Arc::clone(&refuses), Arc::clone(&song.holds));
    song.read_with(move || {
        if refuse.load(Ordering::Relaxed) {
            return None;
        }
        count.fetch_add(1, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(20));
        Some(holds.lock().unwrap().clone())
    });
    song.run(3);
    song.pick(NEW);
    refuses.store(true, Ordering::Relaxed);
    song.window.store(false, Ordering::Relaxed);
    song.run(15);
    refuses.store(false, Ordering::Relaxed);
    song.app.engine.transport.recording = true;
    let before = reads.load(Ordering::Relaxed);
    song.run(30);
    assert_eq!(reads.load(Ordering::Relaxed), before, "left alone");
}

/// Undo of something else restores a document with the plugin's old state, but not the plugin.
#[test]
fn undoing_something_else_keeps_what_was_picked() {
    let mut song = Song::new("undo");
    song.app.run("track.rename", json!({"track": "Vox", "name": "Lead"})).unwrap();
    song.run(3);
    song.pick(NEW);
    song.run(15);
    assert!(song.app.engine.undo());
    song.run(15);
    assert!(song.modified(), "the plugin sounds different from the saved song");
    assert_eq!(song.stored(), Some(state(NEW)), "not only in an autosave from before");
    assert!(song.brings_back(NEW));
    assert!(song.app.engine.can_redo(), "and Redo is still there");
}

/// The same once the plugin's window is closed, when nobody compares it any more.
#[test]
fn undo_after_the_window_closed_keeps_what_was_picked() {
    let mut song = Song::new("undo-closed");
    song.app.run("track.rename", json!({"track": "Vox", "name": "Lead"})).unwrap();
    song.run(3);
    song.pick(NEW);
    song.run(15);
    song.window.store(false, Ordering::Relaxed);
    song.run(15);
    assert!(song.app.engine.undo());
    song.run(15);
    assert!(song.modified(), "the plugin sounds different from the saved song");
    assert_eq!(song.stored(), Some(state(NEW)), "not only in an autosave from before");
    assert!(song.brings_back(NEW));
    assert!(song.app.engine.redo());
    song.run(15);
    assert_eq!(song.stored(), Some(state(NEW)), "and after Redo");
    assert!(song.brings_back(NEW), "and after Redo");
}

/// A plugin can refuse to give its settings for a moment, just when they are needed: it is asked again.
#[test]
fn a_plugin_that_refused_after_its_window_closed_is_asked_again() {
    let mut song = Song::new("refused-closing");
    let refuses = song.can_refuse();
    song.run(3);
    song.pick(NEW);
    refuses.store(true, Ordering::Relaxed);
    song.window.store(false, Ordering::Relaxed);
    song.run(15);
    assert!(!song.modified(), "nothing to store so far");
    refuses.store(false, Ordering::Relaxed);
    song.run(15);
    assert!(song.brings_back(NEW));
}

#[test]
fn a_plugin_that_refused_after_an_undo_is_asked_again() {
    let mut song = Song::new("refused-undo");
    let refuses = song.can_refuse();
    song.app.run("track.rename", json!({"track": "Vox", "name": "Lead"})).unwrap();
    song.run(3);
    song.pick(NEW);
    song.run(15);
    song.window.store(false, Ordering::Relaxed);
    song.run(15);
    refuses.store(true, Ordering::Relaxed);
    assert!(song.app.engine.undo());
    song.run(15);
    assert_eq!(song.stored(), Some(state(OLD)), "nothing to store so far");
    refuses.store(false, Ordering::Relaxed);
    song.run(15);
    assert_eq!(song.stored(), Some(state(NEW)));
    assert!(song.brings_back(NEW));
}

impl Song {
    /// While the switch is on, the plugin gives no settings.
    fn can_refuse(&self) -> Arc<AtomicBool> {
        let refuses = Arc::new(AtomicBool::new(false));
        let (refuse, holds) = (Arc::clone(&refuses), Arc::clone(&self.holds));
        self.read_with(move || (!refuse.load(Ordering::Relaxed)).then(|| holds.lock().unwrap().clone()));
        refuses
    }

    fn stored(&self) -> Option<Vec<u8>> {
        self.app.engine.session().track(self.vox)?.mixer.inserts[0].as_ref()?.state_bytes()
    }

    fn live(&self) -> Option<Vec<u8>> {
        self.app.player().unwrap().capture_states().pop().map(|s| s.2)
    }

    /// The window and the settings of the instance that plays now, as `new` does for the first one.
    fn open_window(&mut self) {
        *self.holds.lock().unwrap() = self.live().unwrap();
        self.window.store(true, Ordering::Relaxed);
        let holds = Arc::clone(&self.holds);
        self.read_with(move || Some(holds.lock().unwrap().clone()));
        self.app.player().unwrap().set_editor(self.vox, 0, Box::new(Window(Arc::clone(&self.window))));
    }

    fn command(&mut self, id: &str, p: serde_json::Value) {
        self.app.run(id, p).unwrap();
    }
}

/// Another width makes the plugin again, and Undo and Redo bring back the one that went with the song then: what was
/// picked in the other one's window doesn't follow it there.
#[test]
fn undo_of_a_width_change_brings_back_what_was_picked_before_it() {
    const LATER: f64 = 1.25;
    for closed in [false, true] {
        let mut song = Song::new(if closed { "width-closed" } else { "width-open" });
        song.run(3);
        song.pick(NEW);
        song.run(15);
        song.command("track.change_width", json!({"tracks": ["Vox"], "format": "mono"}));
        song.run(15);
        assert_eq!((song.live(), song.stored()), (Some(state(NEW)), Some(state(NEW))), "at the new width");
        song.open_window();
        song.run(3);
        song.pick(LATER);
        song.run(15);
        assert_eq!(song.stored(), Some(state(LATER)));
        if closed {
            song.window.store(false, Ordering::Relaxed);
            song.run(15);
        }
        for (id, gain) in [("edit.undo", NEW), ("edit.redo", LATER), ("edit.undo", NEW)] {
            song.command(id, json!({}));
            song.run(15);
            assert_eq!((song.live(), song.stored()), (Some(state(gain)), Some(state(gain))), "{id}, window closed: {closed}");
            assert!(song.brings_back(gain), "{id}, window closed: {closed}");
        }
    }
}

/// A knob turned after the pick, then Undo of the knob and of the step before the pick: the plugin still has the pick.
#[test]
fn undo_past_a_knob_keeps_what_was_picked() {
    let holds = |gain: f64, preset: f64| [gain, preset].into_iter().flat_map(f64::to_le_bytes).collect::<Vec<u8>>();
    let mut song = Song::new("undo-knob");
    song.command("track.rename", json!({"track": "Vox", "name": "Lead"}));
    song.run(3);
    *song.holds.lock().unwrap() = holds(OLD, 1.0);
    song.run(15);
    song.command("mix.insert_param", json!({"track": "Lead", "slot": "a", "param": "7", "value": 1.25}));
    *song.holds.lock().unwrap() = holds(1.25, 1.0);
    song.run(15);
    song.command("edit.undo", json!({}));
    *song.holds.lock().unwrap() = holds(OLD, 1.0);
    song.command("edit.undo", json!({}));
    song.run(15);
    assert_eq!((song.stored(), song.modified()), (Some(holds(OLD, 1.0)), true));
}

/// Settings the plugin refuses at another width: it goes back to those it takes, also when its window stored the refused ones.
#[test]
fn a_width_change_goes_back_past_a_pick_the_plugin_refuses() {
    let mut song = Song::new("pick-refused");
    song.run(3);
    *song.holds.lock().unwrap() = vec![0xff; 16];
    song.run(15);
    song.command("track.change_width", json!({"tracks": ["Vox"], "format": "mono"}));
    song.run(3);
    assert_eq!((song.live(), song.stored()), (Some(state(OLD)), Some(state(OLD))));
}

/// The same for a knob turned before the pick, once the window is closed: Undo and Redo move the knob, the pick stays.
#[test]
fn undo_of_an_earlier_knob_keeps_what_was_picked_after_the_window_closed() {
    let holds = |gain: f64, preset: f64| [gain, preset].into_iter().flat_map(f64::to_le_bytes).collect::<Vec<u8>>();
    let mut song = Song::new("undo-earlier-knob");
    song.command("mix.insert_param", json!({"track": "Vox", "slot": "a", "param": "7", "value": 1.25}));
    *song.holds.lock().unwrap() = holds(1.25, 0.0);
    song.run(3);
    *song.holds.lock().unwrap() = holds(1.25, 1.0);
    song.run(15);
    song.window.store(false, Ordering::Relaxed);
    song.run(15);
    for (id, gain) in [("edit.undo", OLD), ("edit.redo", 1.25)] {
        song.command(id, json!({}));
        *song.holds.lock().unwrap() = holds(gain, 1.0);
        song.run(15);
        assert_eq!((song.stored(), song.modified()), (Some(holds(gain, 1.0)), true), "{id}");
    }
}

/// The same for a pick the plugin says something about, which is stored at once.
#[test]
fn a_width_change_goes_back_past_a_reported_pick_the_plugin_refuses() {
    struct Reports(Window, Arc<AtomicBool>);
    impl PluginEditor for Reports {
        fn open(&mut self) -> Result<(), String> {
            self.0.open()
        }
        fn close(&mut self) {}
        fn is_open(&self) -> bool {
            self.0.is_open()
        }
        fn idle(&mut self) -> Vec<(String, f32)> {
            Vec::new()
        }
        fn state_changed(&mut self) -> bool {
            self.1.swap(false, Ordering::Relaxed)
        }
    }
    let mut song = Song::new("reported-refused");
    let says = Arc::new(AtomicBool::new(false));
    song.app.player().unwrap().set_editor(song.vox, 0, Box::new(Reports(Window(Arc::clone(&song.window)), Arc::clone(&says))));
    song.run(3);
    *song.holds.lock().unwrap() = vec![0xff; 16];
    says.store(true, Ordering::Relaxed);
    song.run(1);
    assert_eq!(song.stored(), Some(vec![0xff; 16]), "stored at once");
    song.command("track.change_width", json!({"tracks": ["Vox"], "format": "mono"}));
    song.run(3);
    assert_eq!((song.live(), song.stored()), (Some(state(OLD)), Some(state(OLD))));
}

/// Two picks that the plugin both refuses at another width: it goes back past both.
#[test]
fn a_width_change_goes_back_past_two_refused_picks() {
    let mut song = Song::new("picks-refused");
    song.run(3);
    for picked in [0xff, 0xfe] {
        *song.holds.lock().unwrap() = vec![picked; 16];
        song.run(15);
        assert_eq!(song.stored(), Some(vec![picked; 16]));
    }
    song.command("track.change_width", json!({"tracks": ["Vox"], "format": "mono"}));
    song.run(3);
    assert_eq!((song.live(), song.stored()), (Some(state(OLD)), Some(state(OLD))));
}
