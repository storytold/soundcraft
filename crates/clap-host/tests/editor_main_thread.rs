//! Plugin editors must be driven from the process main thread, which the standard test harness
//! never uses, so this test binary has its own `main` (`harness = false`). The fixture's GUI is
//! window-less: nothing appears on screen.

mod common;

use soundcraft_dsp::Plugin;
use soundcraft_dsp::plugin_activity::{self, Action, Note};
use std::path::Path;
use std::sync::Mutex;

const GAIN: &str = "clap:org.soundcraft.test.gain";

fn block(p: &mut Box<dyn Plugin>) -> Vec<Vec<f32>> {
    let mut io = vec![vec![1.0f32; 64]; 2];
    p.process(&mut io, 64);
    io
}

/// What the host and the fixture logged, to tell which way they went.
static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn logged(part: &str) -> bool {
    LOG.lock().unwrap().iter().any(|l| l.contains(part))
}

struct Logger;

impl log::Log for Logger {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Debug
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            LOG.lock().unwrap().push(r.args().to_string());
        }
    }
    fn flush(&self) {}
}

fn main() {
    // nextest lists custom-harness tests with `--list`; each binary here is one test.
    if std::env::args().any(|a| a == "--list") {
        println!("editor_main_thread: test");
        return;
    }
    if let Some(dir) = std::env::var_os(CRASH_NOTE_DIR) {
        ends_in_a_callback(Path::new(&dir));
        return;
    }
    if std::env::var_os(UNLISTED).is_some() {
        knows_a_switched_off_plugin_before_any_list();
        return;
    }
    a_crash_in_a_callback_is_named_by_the_next_launch();
    a_switched_off_plugin_is_known_before_anything_read_the_list();
    log::set_logger(&Logger).expect("logger");
    log::set_max_level(log::LevelFilter::Debug);
    common::fixture_dir();
    let mut p = soundcraft_clap_host::create(GAIN).expect("fixture");
    plugin_text_on_the_main_thread(p.as_mut());
    p.prepare(48_000.0, 64, 2);
    let mut ed = p.editor().expect("editor handle");
    assert!(!ed.is_open());
    editor_text_before_any_edit(ed.as_mut());
    // `clap.track-info`: told it changed, the plugin asks for the track's name; the floating
    // editor's title names the track, and both follow a rename (the fixture logs what it gets).
    ed.set_track_name("Kick");
    ed.open().expect("open on the main thread");
    assert!(ed.is_open());
    ed.open().expect("opening again just raises it");
    a_rename_reaches_the_plugin_and_its_window(ed.as_mut());
    // What it does in its first moments isn't someone's hand.
    std::thread::sleep(soundcraft_dsp::GestureTracker::OPENING);
    // Automation moves it meanwhile: a gesture starts from there.
    p.set_param("7", 1.5);
    // The fixture "edits" the gain in its GUI; the edit arrives as an output event of the next
    // block and is reported (in SoundCraft units) by idle.
    let io = block(&mut p);
    assert!((io[0][10] - 0.25).abs() < 1e-6, "{}", io[0][10]);
    // Automation reaches the clicked value before the editor is polled: the click still counts.
    p.set_param("7", 0.25);
    // Only the main thread drives the editor, on every platform (#901). Another thread, named or
    // not, is refused: it neither takes the edit idle reports nor closes or reopens the editor.
    for name in [None, Some("soundcraft-ui")] {
        let mut other = p.editor().expect("editor handle");
        let thread = match name {
            Some(n) => std::thread::Builder::new().name(n.to_string()),
            None => std::thread::Builder::new(),
        };
        let seen = thread
            .spawn(move || {
                let edits = other.idle();
                other.close();
                (edits, other.open().map_err(|e| e.contains("main thread")))
            })
            .expect("spawn")
            .join()
            .expect("no panic");
        assert_eq!(seen, (Vec::new(), Err(true)), "{name:?}");
        assert!(ed.is_open(), "{name:?}");
    }
    assert_eq!(ed.idle(), vec![("7".to_string(), 0.25)]);
    assert_eq!(ed.gestures(), vec![soundcraft_dsp::ParamGesture { id: "7".into(), value: 0.25, before: Some(1.5), held: false }]);
    assert!((ed.param("7").unwrap_or(-1.0) - 0.25).abs() < 1e-6, "the live value follows the edit");
    assert!(ed.idle().is_empty(), "drained");
    // The fixture asks to be shown from inside its own `show`, and edits the gain each time it is shown.
    block(&mut p);
    assert!(ed.idle().is_empty(), "shown once, not again at every idle");
    assert!(ed.is_open(), "raising it hides it only for a moment, whatever the plugin says from inside `hide`");
    // At full gain the fixture declines to be hidden, which could mean it is hidden already: the click
    // gets a fresh editor, shown once (the fixture refuses a second `show` on the same one).
    p.set_param("7", 2.0);
    block(&mut p);
    ed.open().expect("a fresh editor");
    block(&mut p);
    assert!(ed.is_open());
    assert_eq!(ed.idle(), vec![("7".to_string(), 0.25)], "shown once on the fresh editor");
    p.set_param("7", 0.25);
    block(&mut p);
    // The plugin asks to be hidden, and says so again from inside `hide`. The next click brings it back to stay.
    p.set_param("3", 1.0);
    block(&mut p);
    ed.idle();
    assert!(!ed.is_open(), "hidden, as it asked");
    ed.open().expect("open again");
    ed.idle();
    assert!(ed.is_open(), "the request from inside `hide` was about that hide");
    ed.close();
    assert!(!ed.is_open());
    // Through the Plugin trait as well.
    p.open_editor().expect("open via the trait");
    assert!(ed.is_open(), "the handle sees the same editor");
    p.close_editor();
    assert!(!ed.is_open());
    // Dropping the instance with its editor open destroys the GUI first (the fixture asserts
    // that); the handle then refuses politely.
    p.set_param("7", 1.5);
    block(&mut p);
    ed.open().expect("reopen");
    // The edit it makes as its window opens reaches the session, but isn't someone's hand.
    block(&mut p);
    assert_eq!(ed.idle(), vec![("7".to_string(), 0.25)]);
    assert!(ed.gestures().is_empty(), "nobody touched it");
    drop(p);
    assert!(!ed.is_open());
    assert_eq!(ed.param("7"), None, "the plugin is gone");
    assert_eq!(ed.value_from_text("3", "b"), None, "the plugin is gone");
    assert!(ed.open().is_err());
    assert!(ed.idle().is_empty());
    ed.close();
    #[cfg(windows)]
    a_dropped_plugin_leaves_no_message_behind();
    a_plugin_dropped_on_another_thread_goes_on_this_one();
    a_playing_plugin_gets_the_restart_it_asks_for();
    println!("editor_main_thread: ok");
}

/// The open editor was told "Kick": the plugin and the window title get each later name.
fn a_rename_reaches_the_plugin_and_its_window(ed: &mut dyn soundcraft_dsp::PluginEditor) {
    ed.set_track_name("Snare");
    let log = LOG.lock().unwrap().clone();
    let told = log.iter().filter_map(|l| l.strip_prefix("clap plugin: ")).filter(|l| l.starts_with("track name: ") || l.starts_with("title: "));
    assert_eq!(told.collect::<Vec<_>>(), ["track name: Kick", "title: Kick — Fixture Gain", "track name: Snare", "title: Snare — Fixture Gain"]);
    // Both are C strings: a NUL in the track's name must not cut the name or keep the title back.
    ed.set_track_name("To\0m");
    assert!(logged("track name: Tom"), "the name without the NUL");
    assert!(logged("title: Tom — Fixture Gain"), "the title without the NUL");
}

/// #901, #902: another thread lets go of a plugin that has its editor open (the audio device's thread, of
/// its callback). Its handles find it gone at once, but it waits for the main thread to destroy it
/// and its editor: `clap.gui` and `destroy` are main-thread only, and stopping it can leave messages
/// for it there. The fixture asserts that its GUI goes first.
fn a_plugin_dropped_on_another_thread_goes_on_this_one() {
    let drop_elsewhere = |open: bool| {
        LOG.lock().unwrap().clear();
        let mut p = soundcraft_clap_host::create(GAIN).expect("fixture");
        p.prepare(48_000.0, 64, 2);
        block(&mut p);
        let mut ed = p.editor().expect("editor handle");
        if open {
            ed.open().expect("open on the main thread");
        }
        std::thread::Builder::new().name("audio".into()).spawn(move || drop(p)).expect("spawn").join().expect("no panic");
        assert!(!ed.is_open());
        assert_eq!(ed.param("7"), None, "the plugin is gone");
        assert!(ed.idle().is_empty());
        if !open {
            // Asked with its GUI still there, the handle would close that itself, which is the release's job here.
            assert!(ed.open().is_err());
        }
        assert!(!logged("destroyed on"), "it waits for the main thread: {:?}", LOG.lock().unwrap());
        #[cfg(windows)]
        hand_out_messages();
    };
    let gone_here = || {
        assert!(logged("destroyed on its own thread"), "{:?}", LOG.lock().unwrap());
        assert!(!logged("editor still open"), "{:?}", LOG.lock().unwrap());
    };
    for open in [true, false] {
        drop_elsewhere(open);
        std::thread::spawn(soundcraft_clap_host::release_dropped).join().expect("no panic");
        assert!(!logged("destroyed on"), "only the main thread lets go of it");
        soundcraft_clap_host::release_dropped();
        gone_here();
    }
    // The app's exit leaves none behind.
    drop_elsewhere(true);
    soundcraft_clap_host::shutdown();
    gone_here();
    #[cfg(windows)]
    hand_out_messages();
}

/// The plugin finds a new latency while the audio thread plays it, and asks for the restart that
/// makes it count: the handle on the main thread gives it that, and the plugin plays on. The
/// fixture asserts that it is never deactivated while it processes, nor processed while inactive.
fn a_playing_plugin_gets_the_restart_it_asks_for() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let mut p = soundcraft_clap_host::create(GAIN).expect("fixture");
    p.prepare(48_000.0, 64, 2);
    p.set_param("7", 0.5);
    let mut ed = p.editor().expect("handle");
    assert_eq!(p.latency(), 3);
    let (stop, seen) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(3)));
    let (stopping, seeing) = (Arc::clone(&stop), Arc::clone(&seen));
    let audio = std::thread::Builder::new()
        .name("audio".into())
        .spawn(move || {
            let mut mode = 0.0;
            while !stopping.load(Ordering::Relaxed) {
                // Back to the short latency once the long one counts.
                let want = if p.latency() == 16 { 0.0 } else { 2.0 };
                if want != mode {
                    mode = want;
                    p.set_param("3", mode);
                }
                let io = block(&mut p);
                assert!(
                    io[0].iter().all(|x| *x == 0.5) || io[0].iter().all(|x| *x == 0.0),
                    "a block is processed, or silent for the restart: {}",
                    io[0][0]
                );
                seeing.store(p.latency(), Ordering::Relaxed);
                std::thread::yield_now();
            }
            p
        })
        .expect("spawn");
    let begun = std::time::Instant::now();
    for want in [16, 3, 16] {
        while seen.load(Ordering::Relaxed) != want {
            assert!(begun.elapsed().as_secs() < 30, "the latency of {want} never came");
            ed.idle();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    stop.store(true, Ordering::Relaxed);
    let mut p = audio.join().expect("the audio thread is fine");
    assert_eq!(block(&mut p)[0], vec![0.5; 64], "still playing after the restarts");
}

/// The plugin answers choice and value text on the main thread, and refuses text it can't parse.
fn plugin_text_on_the_main_thread(p: &mut dyn Plugin) {
    let info = soundcraft_clap_host::plugin_info(GAIN).expect("info");
    assert_eq!(info.param("3").expect("mode").choices, &["A", "B", "C"], "the main thread reads the plugin's choice text");
    assert_eq!(p.value_text("3", 1.0).as_deref(), Some("B"));
    assert_eq!(p.value_from_text("3", "b"), Some(1.0));
    assert_eq!(p.value_from_text("3", "not a mode"), None);
    assert_eq!(p.value_from_text("3", &"x".repeat(257)), None);
}

/// Text and the live value go through the same main-thread handle as the window, before any GUI
/// edit.
fn editor_text_before_any_edit(ed: &mut dyn soundcraft_dsp::PluginEditor) {
    assert_eq!(ed.value_text("3", 1.0).as_deref(), Some("B"));
    assert_eq!(ed.value_from_text("3", "b"), Some(1.0));
    assert_eq!(ed.value_from_text("3", "nope"), None);
    assert!((ed.param("7").unwrap_or(-1.0) - 1.0).abs() < 1e-6);
}

/// The fixture posts to a window its instances share, when it starts and when it stops, and ends the
/// process if a message arrives for an instance that is gone. A bounce makes, runs and drops one
/// before anyone hands out messages.
#[cfg(windows)]
fn a_dropped_plugin_leaves_no_message_behind() {
    let _first = soundcraft_clap_host::create(GAIN).expect("fixture");
    let mut copy = soundcraft_clap_host::create(GAIN).expect("fixture");
    copy.prepare(48_000.0, 64, 2);
    drop(copy);
    hand_out_messages();
}

#[cfg(windows)]
#[allow(unsafe_code)] // this thread's own message queue
fn hand_out_messages() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW};
    // SAFETY: `PeekMessageW`/`DispatchMessageW` on this thread's own queue; `msg` outlives both.
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            DispatchMessageW(&msg);
        }
    }
}

const CRASH_NOTE_DIR: &str = "SOUNDCRAFT_TEST_CRASH_NOTE_DIR";
/// Set for the callbacks an offline render runs; else the ones the app runs once per frame.
const OFFLINE: &str = "SOUNDCRAFT_TEST_CRASH_OFFLINE";

/// The process that crashes: this test binary again. The plugin is loaded, its window never opened.
fn ends_in_a_callback(dir: &Path) {
    common::fixture_dir();
    let mut p = soundcraft_clap_host::create(GAIN).expect("fixture");
    plugin_activity::start(dir).unwrap();
    let mut ed = p.editor().expect("editor handle");
    std::thread::sleep(std::time::Duration::from_millis(20));
    if std::env::var_os(OFFLINE).is_some() {
        p.idle();
    } else {
        ed.idle();
    }
    plugin_activity::finish();
}

fn a_crash_in_a_callback_is_named_by_the_next_launch() {
    let run = |crash: &str, offline: bool| {
        let tmp = Path::new(env!("CARGO_TARGET_TMPDIR"));
        let dir = tmp.join(format!("callback-note-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        if offline {
            command.env(OFFLINE, "1");
        }
        let mut child = command.env(CRASH_NOTE_DIR, &dir).env("CLAP_FIXTURE_CRASH_IN", crash).spawn().unwrap();
        let ended_well = child.wait().unwrap().success();
        // The process that crashes can't remove the fixture it installed.
        let _ = std::fs::remove_dir_all(tmp.join(format!("clap-fixture-install-{}", child.id())));
        let notes = plugin_activity::take_previous(&dir).notes;
        let _ = std::fs::remove_dir_all(&dir);
        (ended_well, notes)
    };
    let named = vec![Note { plugin: "Fixture Gain".into(), format: "CLAP".into(), action: Action::Callback }];
    assert_eq!(run("on_main_thread", false), (false, named.clone()));
    assert_eq!(run("on_main_thread", true), (false, named.clone()));
    if cfg!(all(unix, not(target_os = "macos"))) {
        assert_eq!(run("on_timer", false), (false, named));
    }
    assert_eq!(run("never", false), (true, Vec::new()), "a normal run leaves nothing to report");
}

const UNLISTED: &str = "SOUNDCRAFT_TEST_UNLISTED";

/// In its own process, since the list is kept for the whole run: nothing has asked for it yet.
fn knows_a_switched_off_plugin_before_any_list() {
    assert_eq!(soundcraft_clap_host::held_name(GAIN), None);
    assert!(!soundcraft_clap_host::is_scanned(), "with nothing switched off there is no need to read the plugin files");
    plugin_activity::hold(&[Note { plugin: "Fixture Gain".into(), format: "CLAP".into(), action: Action::Load }]);
    assert_eq!(soundcraft_clap_host::held_name(GAIN).as_deref(), Some("Fixture Gain"));
}

fn a_switched_off_plugin_is_known_before_anything_read_the_list() {
    let exe = std::env::current_exe().unwrap();
    let ran = std::process::Command::new(exe).env(UNLISTED, "1").env("CLAP_PATH", common::fixture_dir()).status().unwrap();
    assert!(ran.success());
}
